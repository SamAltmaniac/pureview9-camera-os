package au.pureview.appliance.network

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.io.File
import java.io.FileInputStream
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicInteger

/**
 * Asynchronous Wi-Fi DNG/JPEG Auto-Uploader.
 *
 * Streams newly captured or hot-folder-ingested `.dng` and `.jpg` files over 802.11ac Wi-Fi
 * using WebDAV-compatible HTTP `PUT <baseUrl>/<filename>` (works out-of-the-box with
 * `tools/companion/pc_dng_receiver.py`, Nextcloud, Synology/TrueNAS WebDAV, or Nginx DAV).
 */
class AutoUploadManager(context: Context) {

    interface Listener {
        fun onUploadStateChanged(queued: Int, completed: Int, lastError: String?)
    }

    var listener: Listener? = null

    private val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
    private val mainHandler = Handler(Looper.getMainLooper())
    private val queue = LinkedBlockingQueue<File>()
    private val completedCount = AtomicInteger(0)

    @Volatile
    var lastError: String? = null
        private set

    private val worker = Executors.newSingleThreadExecutor { r ->
        Thread(r, "PureViewAutoUploader").apply { isDaemon = true }
    }

    init {
        worker.execute { processLoop() }
    }

    var endpointUrl: String
        get() = prefs.getString(KEY_ENDPOINT_URL, "")?.trim().orEmpty()
        set(value) {
            prefs.edit().putString(KEY_ENDPOINT_URL, value.trim()).apply()
        }

    var isEnabled: Boolean
        get() = prefs.getBoolean(KEY_ENABLED, false)
        set(value) {
            prefs.edit().putBoolean(KEY_ENABLED, value).apply()
        }

    fun getQueuedCount(): Int = queue.size
    fun getCompletedCount(): Int = completedCount.get()

    fun enqueueIfEnabled(file: File) {
        if (!isEnabled || endpointUrl.isBlank()) return
        enqueueNow(file)
    }

    fun enqueueNow(file: File) {
        if (!file.exists() || file.length() <= 0L) return
        if (!queue.contains(file)) {
            queue.offer(file)
            notifyState()
        }
    }

    private fun processLoop() {
        while (!Thread.currentThread().isInterrupted) {
            val file = try {
                queue.take()
            } catch (_: InterruptedException) {
                break
            }
            notifyState()
            val base = endpointUrl.trimEnd('/')
            if (base.isEmpty()) {
                lastError = "No upload URL configured"
                notifyState()
                continue
            }

            var success = false
            for (attempt in 1..2) {
                if (uploadSingleFile(base, file)) {
                    success = true
                    break
                }
                try {
                    Thread.sleep(1200L * attempt)
                } catch (_: InterruptedException) {
                    break
                }
            }

            if (success) {
                completedCount.incrementAndGet()
                lastError = null
            }
            notifyState()
        }
    }

    private fun uploadSingleFile(baseUrl: String, file: File): Boolean {
        val encodedName = URLEncoder.encode(file.name, "UTF-8").replace("+", "%20")
        val targetUrl = "$baseUrl/$encodedName"
        var conn: HttpURLConnection? = null
        return try {
            conn = (URL(targetUrl).openConnection() as HttpURLConnection).apply {
                requestMethod = "PUT"
                doOutput = true
                connectTimeout = 6_000
                readTimeout = 30_000
                setFixedLengthStreamingMode(file.length())
                setRequestProperty("X-Filename", file.name)
                setRequestProperty(
                    "Content-Type",
                    if (file.name.endsWith(".dng", true)) "image/x-adobe-dng" else "image/jpeg"
                )
            }
            FileInputStream(file).use { fis ->
                conn.outputStream.use { os ->
                    fis.copyTo(os, bufferSize = 64 * 1024)
                }
            }
            val code = conn.responseCode
            if (code in 200..299) {
                Log.i(TAG, "Uploaded ${file.name} -> $targetUrl (HTTP $code)")
                true
            } else {
                lastError = "HTTP $code on ${file.name}"
                Log.w(TAG, "Upload failed for ${file.name}: HTTP $code")
                false
            }
        } catch (e: Exception) {
            lastError = e.message ?: "Network error"
            Log.w(TAG, "Upload exception for ${file.name}: ${e.message}")
            false
        } finally {
            conn?.disconnect()
        }
    }

    private fun notifyState() {
        val q = queue.size
        val c = completedCount.get()
        val err = lastError
        mainHandler.post {
            listener?.onUploadStateChanged(q, c, err)
        }
    }

    fun shutdown() {
        worker.shutdownNow()
    }

    companion object {
        private const val TAG = "AutoUploadManager"
        private const val PREFS_NAME = "pureview_appliance_prefs"
        private const val KEY_ENDPOINT_URL = "auto_upload_url"
        private const val KEY_ENABLED = "auto_upload_enabled"
    }
}
