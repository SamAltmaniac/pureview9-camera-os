package au.pureview.appliance.network

import android.util.Log
import au.pureview.appliance.camera.CaptureFormat
import au.pureview.appliance.camera.CaptureSettings
import au.pureview.appliance.camera.EngineMode
import au.pureview.appliance.camera.LightVendorPreset
import au.pureview.appliance.camera.RecordingProfile
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Embedded Zero-Dependency Multi-Threaded HTTP Server (`:8080`) for PureView 9 Camera OS.
 *
 * Endpoints:
 *  - `GET /`                 — Responsive Dark-Mode Web Studio (Live Viewfinder, Remote Shutter,
 *                              Pro ISO/Shutter/Mode/EIS/Preset Controls, RAW DNG + JPEG Gallery, ASIC Probe)
 *  - `GET /api/preview.jpg`  — Live low-latency JPEG frame from the camera viewfinder
 *  - `GET /api/status`       — Current camera settings, shot count, tether, health, sensors, and presets
 *  - `GET /api/presets`      — Lists all unified multi-axis Recording Profiles
 *  - `POST /api/preset`      — Applies a Recording Profile atomically across camera + tether + EIS + OLED
 *  - `POST /api/capture`     — Fires remote shutter
 *  - `POST /api/settings`    — Updates ISO, shutter speed, engine mode, format, EIS, or Light preset
 *  - `GET /api/media`        — Lists recent `.dng` and `.jpg` captures
 *  - `GET /media/<name>`     — Streams full-resolution RAW `.dng` or `.jpg` over 5 GHz Wi-Fi
 *  - `GET /api/probe`        — Serves live Camera2 & Light ASIC vendor-tag reconnaissance JSON
 */
class WifiTetherServer(
    val port: Int = 8080,
    private val bridge: ServerBridge
) {

    interface ServerBridge {
        fun getPreviewJpeg(): ByteArray?
        fun triggerRemoteShutter(): Boolean
        fun getCurrentSettings(): CaptureSettings
        fun applyRemoteSettings(updated: CaptureSettings)
        fun listMediaFiles(): List<File>
        fun getProbeJson(): JSONObject
        fun getUploadStats(): Pair<Int, Int>
        fun getTetherStreamStatus(): JSONObject = JSONObject()
        fun configureTetherStream(payload: JSONObject): JSONObject = getTetherStreamStatus()
        fun getDeviceHealthJson(): JSONObject = JSONObject()
        fun toggleTetherRecording(): JSONObject = getTetherStreamStatus()
        fun toggleOledBlackout(): Boolean = false
        fun launchStockFiveCamera(): Boolean = false
        fun getSensorsJson(): JSONObject = JSONObject()
        fun configureSensors(payload: JSONObject): JSONObject = getSensorsJson()
        fun isVideoStabilizationSupported(): Boolean = true
        fun applyRecordingProfile(profile: RecordingProfile): JSONObject {
            val cur = getCurrentSettings()
            val updated = cur.copy(
                engineMode = profile.engineMode,
                lightPreset = profile.lightPreset,
                format = profile.format,
                videoStabilization = profile.videoStabilization,
                monochromeMode = profile.monochromeMode,
                torchEnabled = profile.torchEnabled,
                manualIso = profile.manualIso,
                manualExposureNs = profile.manualExposureNs,
                manualFocusDiopters = profile.manualFocusDiopters,
                activePreset = profile.id
            )
            applyRemoteSettings(updated)
            val tetherPayload = JSONObject()
                .put("profile", profile.transportProfileId)
                .put("rawOffloadOnly", profile.rawOffloadOnly)
                .put("oledBlackout", profile.oledBlackout)
            profile.videoWidthOverride?.let { tetherPayload.put("width", it) }
            profile.videoHeightOverride?.let { tetherPayload.put("height", it) }
            profile.videoFpsOverride?.let { tetherPayload.put("fps", it) }
            profile.videoBitrateMbpsOverride?.let { tetherPayload.put("bitrateMbps", it) }
            val tether = configureTetherStream(tetherPayload)
            return JSONObject()
                .put("preset", profile.toJson())
                .put("settings", updated.toJson())
                .put("tether", tether)
        }
    }

    private val running = AtomicBoolean(false)
    private var serverSocket: ServerSocket? = null
    private var acceptExecutor: ExecutorService? = null
    private var clientPool: ExecutorService? = null

    val isRunning: Boolean
        get() = running.get()

    fun start(): Boolean {
        if (running.getAndSet(true)) return true
        return try {
            val sock = ServerSocket().apply {
                reuseAddress = true
                bind(InetSocketAddress("0.0.0.0", port))
            }
            serverSocket = sock
            clientPool = Executors.newCachedThreadPool { r ->
                Thread(r, "PureViewHttpWorker").apply { isDaemon = true }
            }
            acceptExecutor = Executors.newSingleThreadExecutor { r ->
                Thread(r, "PureViewHttpAccept").apply { isDaemon = true }
            }.also { exec ->
                exec.execute { acceptLoop(sock) }
            }
            Log.i(TAG, "PureView Wi-Fi Studio Server listening on port $port")
            true
        } catch (e: Exception) {
            Log.e(TAG, "Failed starting Wi-Fi server on port $port", e)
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
        acceptExecutor?.shutdownNow()
        acceptExecutor = null
        clientPool?.shutdownNow()
        clientPool = null
    }

    private fun acceptLoop(sock: ServerSocket) {
        while (running.get() && !sock.isClosed) {
            try {
                val client = sock.accept()
                client.soTimeout = 15_000
                clientPool?.execute { handleClient(client) }
            } catch (_: Exception) {
                if (!running.get()) break
            }
        }
    }

    private fun handleClient(socket: Socket) {
        socket.use { s ->
            try {
                val input = BufferedInputStream(s.getInputStream())
                val output = BufferedOutputStream(s.getOutputStream())

                val reqLine = readAsciiLine(input) ?: return
                val parts = reqLine.split(" ")
                if (parts.size < 2) return
                val method = parts[0].uppercase()
                val rawTarget = parts[1]
                val path = rawTarget.substringBefore("?")

                val headers = mutableMapOf<String, String>()
                while (true) {
                    val line = readAsciiLine(input) ?: break
                    if (line.isEmpty()) break
                    val idx = line.indexOf(':')
                    if (idx > 0) {
                        headers[line.substring(0, idx).trim().lowercase()] =
                            line.substring(idx + 1).trim()
                    }
                }

                val contentLen = headers["content-length"]?.toIntOrNull()?.coerceIn(0, 1_048_576) ?: 0
                val bodyBytes = if (contentLen > 0) readExactBytes(input, contentLen) else ByteArray(0)

                routeRequest(method, path, bodyBytes, output)
                output.flush()
            } catch (_: Exception) {
            }
        }
    }

    private fun routeRequest(method: String, path: String, body: ByteArray, out: OutputStream) {
        when {
            method == "GET" && (path == "/" || path == "/index.html") -> {
                val html = WEB_STUDIO_HTML.toByteArray(Charsets.UTF_8)
                writeBytesResponse(out, 200, "text/html; charset=utf-8", html)
            }

            method == "GET" && path == "/api/preview.jpg" -> {
                val frame = bridge.getPreviewJpeg()
                if (frame != null) {
                    writeBytesResponse(out, 200, "image/jpeg", frame, extraHeaders = listOf("Cache-Control: no-store"))
                } else {
                    writeJsonResponse(out, 503, JSONObject().put("error", "viewfinder_unavailable"))
                }
            }

            method == "GET" && path == "/api/status" -> {
                val (queued, synced) = bridge.getUploadStats()
                val json = JSONObject().apply {
                    put("settings", bridge.getCurrentSettings().toJson())
                    put("eisSupported", bridge.isVideoStabilizationSupported())
                    put("uploadQueued", queued)
                    put("uploadSynced", synced)
                    put("mediaCount", bridge.listMediaFiles().size)
                    put("tether", bridge.getTetherStreamStatus())
                    put("health", bridge.getDeviceHealthJson())
                    put("sensors", bridge.getSensorsJson())
                }
                writeJsonResponse(out, 200, json)
            }

            method == "GET" && path == "/api/presets" -> {
                writeJsonResponse(
                    out,
                    200,
                    JSONObject()
                        .put("activePreset", bridge.getCurrentSettings().activePreset ?: JSONObject.NULL)
                        .put("presets", RecordingProfile.allToJsonArray())
                )
            }

            method == "POST" && path == "/api/preset" -> {
                val payload = JSONObject(String(body, Charsets.UTF_8).ifBlank { "{}" })
                val presetId = payload.optString("preset", payload.optString("id", ""))
                val profile = RecordingProfile.fromId(presetId)
                if (profile == null) {
                    writeJsonResponse(
                        out,
                        404,
                        JSONObject().put("error", "unknown_preset").put("available", RecordingProfile.allToJsonArray())
                    )
                } else {
                    writeJsonResponse(out, 200, bridge.applyRecordingProfile(profile))
                }
            }

            method == "GET" && path == "/api/sensors" -> {
                writeJsonResponse(out, 200, bridge.getSensorsJson())
            }

            method == "POST" && path == "/api/sensors/config" -> {
                val payload = JSONObject(String(body, Charsets.UTF_8).ifBlank { "{}" })
                writeJsonResponse(out, 200, bridge.configureSensors(payload))
            }

            method == "GET" && path == "/watch" -> {
                val html = WATCH_UI_HTML.toByteArray(Charsets.UTF_8)
                writeBytesResponse(out, 200, "text/html; charset=utf-8", html)
            }

            method == "GET" && path == "/remote" -> {
                val html = MOBILE_REMOTE_HTML.toByteArray(Charsets.UTF_8)
                writeBytesResponse(out, 200, "text/html; charset=utf-8", html)
            }

            (method == "GET" || method == "POST") && path == "/watch/status" -> {
                val text = formatWatchStatusLine()
                writeBytesResponse(out, 200, "text/plain; charset=utf-8", text.toByteArray(Charsets.UTF_8))
            }

            (method == "GET" || method == "POST") && path == "/watch/toggle-rec" -> {
                val tether = bridge.toggleTetherRecording()
                val prefix = if (tether.optBoolean("videoStreaming", false)) "REC STARTED" else "REC STOPPED"
                val text = "$prefix | ${formatWatchStatusLine()}"
                writeBytesResponse(out, 200, "text/plain; charset=utf-8", text.toByteArray(Charsets.UTF_8))
            }

            (method == "GET" || method == "POST") && path == "/watch/shutter" -> {
                val ok = bridge.triggerRemoteShutter()
                val prefix = if (ok) "SHUTTER FIRED" else "SHUTTER ERROR"
                val text = "$prefix | ${formatWatchStatusLine()}"
                writeBytesResponse(out, if (ok) 200 else 500, "text/plain; charset=utf-8", text.toByteArray(Charsets.UTF_8))
            }

            (method == "GET" || method == "POST") && path == "/watch/blackout" -> {
                val on = bridge.toggleOledBlackout()
                val text = "OLED BLACKOUT ${if (on) "ON" else "OFF"} | ${formatWatchStatusLine()}"
                writeBytesResponse(out, 200, "text/plain; charset=utf-8", text.toByteArray(Charsets.UTF_8))
            }

            method == "POST" && path == "/api/tether" -> {
                val payload = JSONObject(String(body, Charsets.UTF_8).ifBlank { "{}" })
                val updated = bridge.configureTetherStream(payload)
                writeJsonResponse(out, 200, updated)
            }

            method == "POST" && path == "/api/capture" -> {
                val ok = bridge.triggerRemoteShutter()
                writeJsonResponse(out, if (ok) 200 else 500, JSONObject().put("triggered", ok))
            }

            method == "POST" && path == "/api/launch-5cam" -> {
                val ok = bridge.launchStockFiveCamera()
                writeJsonResponse(out, if (ok) 200 else 404, JSONObject().put("launched", ok))
            }

            method == "POST" && path == "/api/settings" -> {
                val payload = JSONObject(String(body, Charsets.UTF_8).ifBlank { "{}" })
                val cur = bridge.getCurrentSettings()
                val updated = applyJsonToSettings(cur, payload)
                bridge.applyRemoteSettings(updated)
                writeJsonResponse(out, 200, JSONObject().put("settings", updated.toJson()))
            }

            method == "GET" && path == "/api/media" -> {
                val arr = JSONArray()
                for (f in bridge.listMediaFiles()) {
                    arr.put(JSONObject().apply {
                        put("name", f.name)
                        put("sizeBytes", f.length())
                        put("sizeMb", String.format("%.2f", f.length() / (1024.0 * 1024.0)))
                        put("isRawDng", f.name.endsWith(".dng", true))
                        put("lastModified", f.lastModified())
                        put("url", "/media/${f.name}")
                    })
                }
                writeJsonResponse(out, 200, JSONObject().put("files", arr))
            }

            method == "GET" && path.startsWith("/media/") -> {
                val requestedName = URLDecoder.decode(path.removePrefix("/media/"), "UTF-8")
                val safeBase = File(requestedName).name
                val match = bridge.listMediaFiles().firstOrNull { it.name == safeBase }
                if (match == null || !match.exists()) {
                    writeJsonResponse(out, 404, JSONObject().put("error", "not_found"))
                } else {
                    streamFileResponse(out, match)
                }
            }

            method == "GET" && path == "/api/probe" -> {
                writeJsonResponse(out, 200, bridge.getProbeJson())
            }

            else -> {
                writeJsonResponse(out, 404, JSONObject().put("error", "unknown_endpoint"))
            }
        }
    }

    companion object {
        private const val TAG = "WifiTetherServer"

        fun applyJsonToSettings(cur: CaptureSettings, json: JSONObject): CaptureSettings {
            val mode = json.optString("engineMode", "")
                .let { name -> EngineMode.values().firstOrNull { it.name == name } }
                ?: cur.engineMode

            val fmt = json.optString("format", "")
                .let { name -> CaptureFormat.values().firstOrNull { it.name == name } }
                ?: cur.format

            val preset = json.optString("lightPreset", "")
                .let { name -> LightVendorPreset.values().firstOrNull { it.name == name } }
                ?: cur.lightPreset

            val eis = if (json.has("videoStabilization")) {
                json.optBoolean("videoStabilization", cur.videoStabilization)
            } else cur.videoStabilization

            val mono = if (json.has("monochromeMode")) {
                json.optBoolean("monochromeMode", cur.monochromeMode)
            } else cur.monochromeMode

            val torch = if (json.has("torchEnabled")) {
                json.optBoolean("torchEnabled", cur.torchEnabled)
            } else cur.torchEnabled

            val focusDiopters = if (json.has("manualFocusDiopters")) {
                if (json.isNull("manualFocusDiopters")) null
                else {
                    val v = json.optDouble("manualFocusDiopters", -1.0)
                    if (v < 0.0) null else v.toFloat()
                }
            } else cur.manualFocusDiopters

            val activePreset = if (json.has("activePreset")) {
                if (json.isNull("activePreset")) null else json.optString("activePreset", "").ifBlank { null }
            } else cur.activePreset

            val iso = if (json.has("manualIso")) {
                if (json.isNull("manualIso") || json.optInt("manualIso", 0) <= 0) null
                else json.optInt("manualIso")
            } else cur.manualIso

            val expNs = if (json.has("manualExposureNs")) {
                if (json.isNull("manualExposureNs") || json.optLong("manualExposureNs", 0L) <= 0L) null
                else json.optLong("manualExposureNs")
            } else cur.manualExposureNs

            val camId = json.optString("cameraId", cur.cameraId).ifBlank { cur.cameraId }

            return cur.copy(
                cameraId = camId,
                engineMode = mode,
                format = fmt,
                lightPreset = preset,
                videoStabilization = eis,
                monochromeMode = mono,
                torchEnabled = torch,
                activePreset = activePreset,
                manualIso = iso,
                manualExposureNs = expNs,
                manualFocusDiopters = focusDiopters
            )
        }

        private fun readAsciiLine(input: InputStream): String? {
            val buf = ByteArrayOutputStream(128)
            var sawByte = false
            while (true) {
                val b = input.read()
                if (b == -1) return if (sawByte) buf.toString("ISO-8859-1").trimEnd('\r') else null
                sawByte = true
                if (b == '\n'.code) break
                buf.write(b)
                if (buf.size() > 8192) break
            }
            return buf.toString("ISO-8859-1").trimEnd('\r')
        }

        private fun readExactBytes(input: InputStream, count: Int): ByteArray {
            val out = ByteArray(count)
            var offset = 0
            while (offset < count) {
                val read = input.read(out, offset, count - offset)
                if (read <= 0) break
                offset += read
            }
            return if (offset == count) out else out.copyOf(offset)
        }

        private fun writeJsonResponse(out: OutputStream, status: Int, json: JSONObject) {
            writeBytesResponse(
                out,
                status,
                "application/json; charset=utf-8",
                (json.toString() + "\n").toByteArray(Charsets.UTF_8),
                extraHeaders = listOf("Cache-Control: no-store")
            )
        }

        private fun writeBytesResponse(
            out: OutputStream,
            status: Int,
            contentType: String,
            body: ByteArray,
            extraHeaders: List<String> = emptyList()
        ) {
            val reason = when (status) {
                200 -> "OK"
                201 -> "Created"
                404 -> "Not Found"
                503 -> "Service Unavailable"
                else -> "Error"
            }
            val hdr = buildString {
                append("HTTP/1.1 $status $reason\r\n")
                append("Content-Type: $contentType\r\n")
                append("Content-Length: ${body.size}\r\n")
                append("Connection: close\r\n")
                for (h in extraHeaders) append("$h\r\n")
                append("\r\n")
            }
            out.write(hdr.toByteArray(Charsets.US_ASCII))
            out.write(body)
        }

        private fun streamFileResponse(out: OutputStream, file: File) {
            val mime = if (file.name.endsWith(".dng", true)) "image/x-adobe-dng" else "image/jpeg"
            val hdr = buildString {
                append("HTTP/1.1 200 OK\r\n")
                append("Content-Type: $mime\r\n")
                append("Content-Length: ${file.length()}\r\n")
                append("Content-Disposition: attachment; filename=\"${file.name}\"\r\n")
                append("Connection: close\r\n\r\n")
            }
            out.write(hdr.toByteArray(Charsets.US_ASCII))
            FileInputStream(file).use { fis ->
                fis.copyTo(out, bufferSize = 64 * 1024)
            }
        }

        private const val WEB_STUDIO_HTML = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>PureView 9 Wireless Camera Studio</title>
<style>
  :root { color-scheme: dark; --bg:#090b10; --card:#121722; --accent:#6ee7ff; --gold:#ffd580; --ok:#8affa8; --txt:#eef2f7; }
  * { box-sizing: border-box; font-family: system-ui, -apple-system, sans-serif; }
  body { margin: 0; background: var(--bg); color: var(--txt); padding: 16px; }
  header { display:flex; flex-wrap:wrap; justify-content:space-between; align-items:center; gap:12px; margin-bottom:16px; }
  h1 { font-size: 1.2rem; margin: 0; letter-spacing: 0.02em; }
  .badge { background:#1c2434; padding:6px 10px; border-radius:999px; font-size:0.8rem; color:var(--ok); font-family:monospace; }
  .grid { display:grid; grid-template-columns: 1.35fr 1fr; gap: 16px; }
  @media (max-width: 900px) { .grid { grid-template-columns: 1fr; } }
  .card { background: var(--card); border: 1px solid #232c3d; border-radius: 14px; padding: 14px; }
  .vf-wrap { position:relative; background:#000; border-radius:10px; overflow:hidden; aspect-ratio:4/3; display:flex; align-items:center; justify-content:center; }
  #vf { width:100%; height:100%; object-fit:contain; }
  .controls { display:grid; grid-template-columns: repeat(auto-fit, minmax(130px, 1fr)); gap:8px; margin-top:12px; }
  select, button { background:#1b2232; color:var(--txt); border:1px solid #2f3b52; border-radius:10px; padding:9px 10px; font-size:0.85rem; cursor:pointer; }
  button.shutter { background:var(--accent); color:#051018; font-weight:700; font-size:0.95rem; border:none; }
  button.shutter:active { transform:scale(0.98); }
  .media-list { max-height: 440px; overflow-y: auto; display:flex; flex-direction:column; gap:8px; margin-top:10px; }
  .media-item { display:flex; justify-content:space-between; align-items:center; background:#182030; padding:9px 12px; border-radius:10px; font-size:0.83rem; }
  .tag-dng { background:#3a2e14; color:var(--gold); padding:2px 7px; border-radius:6px; font-weight:600; margin-right:8px; font-family:monospace; }
  .tag-jpg { background:#16303b; color:var(--accent); padding:2px 7px; border-radius:6px; margin-right:8px; font-family:monospace; }
  a.dl { color:var(--ok); text-decoration:none; font-weight:600; }
  pre { background:#0b0e15; padding:10px; border-radius:10px; overflow-x:auto; font-size:0.76rem; max-height:240px; color:#c6d4e6; }
</style>
</head>
<body>
<header>
  <h1>PureView 9 Wireless Camera Studio</h1>
  <div id="statusBadge" class="badge">Connecting...</div>
</header>
<div class="grid">
  <div class="card">
    <div class="vf-wrap"><img id="vf" alt="Live Remote Viewfinder" /></div>
    <div class="controls">
      <button class="shutter" onclick="fireShutter()">CAPTURE SHOT</button>
      <select id="selMode" onchange="pushSettings()">
        <option value="LIGHT_5CAM_DIRECT">5-Cam ASIC (Direct)</option>
        <option value="FAST_CAMERA2_PRO">Fast Pro (Zero-Lag)</option>
        <option value="HYBRID_STOCK_5CAM">Hybrid Stock 5-Cam</option>
      </select>
      <select id="selPreset" onchange="pushSettings()">
        <option value="FUSION_5CAM">ASIC: 5-Cam HDR</option>
        <option value="MONO_3CAM">ASIC: 3-Cam Mono</option>
        <option value="DEPTH_1200">ASIC: 1200-Depth</option>
        <option value="NONE">ASIC: Standard HAL</option>
      </select>
      <select id="selFormat" onchange="pushSettings()">
        <option value="RAW_PLUS_JPEG">DNG + JPEG</option>
        <option value="RAW_DNG_ONLY">RAW DNG Only</option>
        <option value="JPEG_ONLY">JPEG Only</option>
      </select>
      <select id="selIso" onchange="pushSettings()">
        <option value="0">ISO AUTO</option>
        <option value="100">ISO 100</option>
        <option value="200">ISO 200</option>
        <option value="400">ISO 400</option>
        <option value="800">ISO 800</option>
        <option value="1600">ISO 1600</option>
        <option value="3200">ISO 3200</option>
      </select>
      <select id="selExp" onchange="pushSettings()">
        <option value="0">Shutter AUTO</option>
        <option value="1000000">1/1000s</option>
        <option value="4000000">1/250s</option>
        <option value="16666667">1/60s</option>
        <option value="66666667">1/15s</option>
        <option value="250000000">1/4s</option>
        <option value="1000000000">1.0s</option>
      </select>
      <select id="selEis" onchange="pushSettings()">
        <option value="0">EIS: OFF (Gyroflow)</option>
        <option value="1">EIS: ON (In-Cam)</option>
      </select>
      <select id="selMono" onchange="pushSettings()">
        <option value="0">Color</option>
        <option value="1">Mono B&amp;W (Night)</option>
      </select>
      <select id="selTorch" onchange="pushSettings()">
        <option value="0">Torch: OFF</option>
        <option value="1">Torch: ON</option>
      </select>
      <select id="selRecPreset" onchange="applyRecPreset()">
        <option value="">Recording Profile...</option>
        <option value="cinema-4k-gyro">4K30 Cinema (Gyroflow)</option>
        <option value="webcam-1080p60-eis">1080p60 Live Webcam (EIS)</option>
        <option value="handheld-wifi-eis">5GHz Handheld Video (EIS)</option>
        <option value="scanner-5cam-3d">5-Cam 3D Scanner Station</option>
        <option value="monochrome-raw-studio">Fine-Art 3x Mono / L-RGB</option>
        <option value="lowlight-longrange">Low-Light / Safe RF</option>
        <option value="security-night-close">Night Security / Blair Witch (Close)</option>
        <option value="lowlight-close-stealth">Low-Light Close Stealth (HQ, No Torch)</option>
      </select>
    </div>
  </div>
  <div class="card">
    <div style="display:flex;justify-content:space-between;align-items:center;">
      <strong>Captured RAW DNG &amp; JPEG Files</strong>
      <button onclick="refreshMedia()">Refresh</button>
    </div>
    <div id="mediaList" class="media-list"></div>
    <div style="margin-top:14px;display:flex;justify-content:space-between;align-items:center;">
      <strong>Camera2 &amp; Light ASIC Probe</strong>
      <button onclick="loadProbe()">Inspect HAL</button>
    </div>
    <pre id="probeBox">Click "Inspect HAL" to view physical Camera IDs and Vendor Tags.</pre>
  </div>
</div>
<script>
let syncingUi = false;
function loopPreview() {
  const img = document.getElementById('vf');
  const next = new Image();
  next.onload = () => { img.src = next.src; setTimeout(loopPreview, 220); };
  next.onerror = () => { setTimeout(loopPreview, 1000); };
  next.src = '/api/preview.jpg?t=' + Date.now();
}
async function pollStatus() {
  try {
    const r = await fetch('/api/status');
    const d = await r.json();
    const s = d.settings;
    const eisTag = s.videoStabilization ? ' | EIS:ON' : ' | EIS:OFF';
    const monoTag = s.monochromeMode ? ' | B&W' : '';
    document.getElementById('statusBadge').textContent =
      s.engineLabel + ' | ' + s.formatLabel + eisTag + monoTag + ' | Shots: ' + d.mediaCount + ' | Synced: ' + d.uploadSynced;
    syncingUi = true;
    document.getElementById('selMode').value = s.engineMode;
    document.getElementById('selPreset').value = s.lightPreset;
    document.getElementById('selFormat').value = s.format;
    document.getElementById('selIso').value = s.manualIso || 0;
    document.getElementById('selExp').value = s.manualExposureNs || 0;
    document.getElementById('selEis').value = s.videoStabilization ? '1' : '0';
    document.getElementById('selMono').value = s.monochromeMode ? '1' : '0';
    document.getElementById('selTorch').value = s.torchEnabled ? '1' : '0';
    document.getElementById('selRecPreset').value = s.activePreset || '';
    syncingUi = false;
  } catch (e) {}
}
async function pushSettings() {
  if (syncingUi) return;
  const iso = parseInt(document.getElementById('selIso').value, 10);
  const exp = parseInt(document.getElementById('selExp').value, 10);
  await fetch('/api/settings', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({
      engineMode: document.getElementById('selMode').value,
      lightPreset: document.getElementById('selPreset').value,
      format: document.getElementById('selFormat').value,
      videoStabilization: document.getElementById('selEis').value === '1',
      monochromeMode: document.getElementById('selMono').value === '1',
      torchEnabled: document.getElementById('selTorch').value === '1',
      manualIso: iso > 0 ? iso : null,
      manualExposureNs: exp > 0 ? exp : null
    })
  });
  pollStatus();
}
async function applyRecPreset() {
  if (syncingUi) return;
  const p = document.getElementById('selRecPreset').value;
  if (!p) return;
  await fetch('/api/preset', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({preset: p})
  });
  pollStatus();
}
async function fireShutter() {
  await fetch('/api/capture', {method:'POST'});
  setTimeout(refreshMedia, 1200);
}
async function refreshMedia() {
  const r = await fetch('/api/media');
  const d = await r.json();
  const box = document.getElementById('mediaList');
  box.innerHTML = d.files.map(function(f) {
    const cls = f.isRawDng ? 'tag-dng' : 'tag-jpg';
    const badge = f.isRawDng ? 'DNG' : 'JPG';
    return '<div class="media-item">' +
      '<div><span class="' + cls + '">' + badge + '</span>' + f.name + '</div>' +
      '<div><span style="color:#9ab;margin-right:10px;">' + f.sizeMb + ' MB</span>' +
      '<a class="dl" href="' + f.url + '" download>Download</a></div></div>';
  }).join('') || '<div style="color:#89a;font-size:0.85rem;">No shots in DCIM/PureView or DCIM/Camera yet.</div>';
}
async function loadProbe() {
  const r = await fetch('/api/probe');
  const d = await r.json();
  document.getElementById('probeBox').textContent = JSON.stringify(d, null, 2);
}
loopPreview();
pollStatus();
refreshMedia();
setInterval(pollStatus, 3000);
</script>
</body>
</html>"""

        private const val WATCH_UI_HTML = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover"/>
<title>PV9 Watch</title>
<style>
  body { margin:0; padding:10px; background:#000; color:#fff; font-family:-apple-system,system-ui,sans-serif; text-align:center; }
  .st { font-size:13px; color:#9fd8ff; margin-bottom:10px; font-family:monospace; line-height:1.35; }
  .hot { color:#ff6b6b !important; font-weight:700; }
  button { width:100%; padding:14px 8px; margin:6px 0; border:0; border-radius:14px; font-size:16px; font-weight:700; color:#fff; }
  .rec { background:#c62828; }
  .rec.live { background:#ff3b30; box-shadow:0 0 12px #ff3b30; }
  .sht { background:#1e6bff; }
  .blk { background:#222; color:#ccc; font-size:13px; padding:10px; }
</style>
</head>
<body>
  <div id="st" class="st">Connecting...</div>
  <button id="bRec" class="rec" onclick="act('/watch/toggle-rec')">REC / STREAM</button>
  <button class="sht" onclick="act('/watch/shutter')">SHUTTER</button>
  <button class="blk" onclick="act('/watch/blackout')">OLED BLACKOUT</button>
<script>
async function poll() {
  try {
    const r = await fetch('/watch/status');
    const txt = await r.text();
    const el = document.getElementById('st');
    el.textContent = txt;
    el.className = txt.indexOf('HOT') >= 0 ? 'st hot' : 'st';
    document.getElementById('bRec').className = txt.indexOf('LIVE') === 0 ? 'rec live' : 'rec';
  } catch (e) {
    document.getElementById('st').textContent = 'Offline';
  }
}
async function act(u) {
  try {
    const r = await fetch(u, {method:'POST'});
    document.getElementById('st').textContent = await r.text();
    setTimeout(poll, 600);
  } catch (e) {}
}
poll();
setInterval(poll, 2500);
</script>
</body>
</html>"""

        private const val MOBILE_REMOTE_HTML = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1,user-scalable=no,viewport-fit=cover"/>
<meta name="apple-mobile-web-app-capable" content="yes"/>
<meta name="apple-mobile-web-app-status-bar-style" content="black-translucent"/>
<title>PureView 9 Remote</title>
<style>
  * { box-sizing:border-box; -webkit-tap-highlight-color:transparent; }
  body { margin:0; padding:12px 14px 28px; background:#000; color:#eef2f7; font-family:-apple-system,system-ui,sans-serif; max-width:520px; margin-inline:auto; }
  .top { display:flex; justify-content:space-between; align-items:center; margin-bottom:10px; }
  .title { font-size:17px; font-weight:700; letter-spacing:0.3px; }
  .badge { font-size:12px; font-family:monospace; padding:4px 9px; border-radius:999px; background:#141a22; color:#7fd8ff; }
  .badge.live { background:#450e12; color:#ff6b6b; }
  .hud { display:grid; grid-template-columns:repeat(3,1fr); gap:8px; margin-bottom:10px; }
  .pill { background:#11161d; border:1px solid #1e2733; border-radius:12px; padding:8px; text-align:center; }
  .pill .k { font-size:10px; color:#8b9bb0; text-transform:uppercase; }
  .pill .v { font-size:14px; font-weight:700; font-family:monospace; margin-top:2px; }
  .warn { color:#ffb74d !important; }
  .hot { color:#ff5252 !important; }
  .vf-wrap { position:relative; background:#0b0e13; border:1px solid #1e2733; border-radius:14px; overflow:hidden; margin-bottom:12px; min-height:56px; display:flex; align-items:center; justify-content:center; }
  .vf-wrap img { width:100%; display:block; max-height:260px; object-fit:contain; }
  .vf-off { color:#6c7a89; font-size:12px; padding:16px; }
  .actions { display:grid; grid-template-columns:1fr 1fr; gap:10px; margin-bottom:10px; }
  button { border:0; border-radius:16px; font-size:16px; font-weight:700; color:#fff; padding:18px 12px; cursor:pointer; }
  button:active { opacity:0.8; transform:scale(0.98); }
  .btn-rec { background:#b71c1c; }
  .btn-rec.live { background:#ff3b30; box-shadow:0 0 18px rgba(255,59,48,0.45); }
  .btn-sht { background:#1b6ef3; }
  .sub-actions { display:grid; grid-template-columns:1fr 1fr; gap:8px; margin-bottom:12px; }
  .btn-sub { background:#171e28; color:#d5dfeb; font-size:13px; padding:12px 10px; border:1px solid #263242; border-radius:12px; }
  .card { background:#0f141b; border:1px solid #1e2733; border-radius:14px; padding:12px; }
  .row { display:flex; align-items:center; justify-content:space-between; gap:10px; margin:8px 0; }
  .row label { font-size:13px; color:#9eb0c4; }
  select { background:#171f2a; color:#fff; border:1px solid #2b394c; border-radius:10px; padding:8px 10px; font-size:14px; min-width:165px; }
  .toast { margin-top:10px; font-size:12px; font-family:monospace; color:#8ce99a; text-align:center; min-height:18px; }
</style>
</head>
<body>
  <div class="top">
    <div class="title">PureView 9 Remote</div>
    <div id="stateBadge" class="badge">STANDBY</div>
  </div>

  <div class="hud">
    <div class="pill"><div class="k">Battery</div><div id="vBat" class="v">--%</div></div>
    <div class="pill"><div class="k">Temp</div><div id="vTemp" class="v">--°C</div></div>
    <div class="pill"><div class="k">Shots / Drops</div><div id="vShots" class="v">0 / 0</div></div>
  </div>

  <div class="vf-wrap">
    <img id="vf" style="display:none;" alt="Viewfinder"/>
    <div id="vfOff" class="vf-off">Preview paused (saves Wi-Fi bandwidth)</div>
  </div>

  <div class="actions">
    <button id="btnRec" class="btn-rec" onclick="toggleRec()">START REC</button>
    <button class="btn-sht" onclick="fireShutter()">SHUTTER</button>
  </div>

  <div class="sub-actions">
    <button id="btnBlackout" class="btn-sub" onclick="toggleBlackout()">OLED Blackout</button>
    <button id="btnPreview" class="btn-sub" onclick="togglePreview()">Preview: OFF</button>
  </div>

  <div class="card">
    <div class="row">
      <label>Recording Preset</label>
      <select id="selRecPreset" onchange="applyRecPreset()">
        <option value="">Custom</option>
        <option value="cinema-4k-gyro">4K30 Cinema (Gyro)</option>
        <option value="webcam-1080p60-eis">1080p60 Webcam (EIS)</option>
        <option value="handheld-wifi-eis">5G Handheld (EIS)</option>
        <option value="scanner-5cam-3d">5-Cam 3D Scanner</option>
        <option value="monochrome-raw-studio">3x Mono / L-RGB</option>
        <option value="lowlight-longrange">Low-Light / Safe RF</option>
        <option value="security-night-close">Night Security / Blair Witch</option>
        <option value="lowlight-close-stealth">Low-Light Close Stealth (HQ)</option>
      </select>
    </div>
    <div class="row">
      <label>Stream Profile</label>
      <select id="selProfile" onchange="applyProfile()">
        <option value="usb-studio">USB-C 4K30 (100M)</option>
        <option value="usb-1080p60">USB-C 1080p60 (80M)</option>
        <option value="wifi-5g">Wi-Fi 5G 1080p30 (28M)</option>
        <option value="wifi-safe">Wi-Fi Safe 720p30 (10M)</option>
      </select>
    </div>
    <div class="row">
      <label>In-Cam EIS</label>
      <select id="selEis" onchange="pushCamSettings()">
        <option value="0">OFF (Gyroflow)</option>
        <option value="1">ON (Stabilized)</option>
      </select>
    </div>
    <div class="row">
      <label>Look / Torch</label>
      <select id="selMono" onchange="pushCamSettings()" style="min-width:105px;">
        <option value="0">Color</option>
        <option value="1">Night B&amp;W</option>
      </select>
      <select id="selTorch" onchange="pushCamSettings()" style="min-width:95px;">
        <option value="0">Torch OFF</option>
        <option value="1">Torch ON</option>
      </select>
    </div>
    <div class="row">
      <label>ISO</label>
      <select id="selIso" onchange="pushCamSettings()">
        <option value="0">Auto</option>
        <option value="100">100</option>
        <option value="200">200</option>
        <option value="400">400</option>
        <option value="800">800</option>
        <option value="1600">1600</option>
      </select>
    </div>
    <div class="row">
      <label>Shutter</label>
      <select id="selExp" onchange="pushCamSettings()">
        <option value="0">Auto</option>
        <option value="1000000">1/1000</option>
        <option value="4000000">1/250</option>
        <option value="16666667">1/60</option>
        <option value="33333333">1/30</option>
        <option value="66666667">1/15</option>
        <option value="250000000">1/4s</option>
      </select>
    </div>
  </div>
  <div id="toast" class="toast"></div>

<script>
let previewOn = false;
let syncing = false;
function setToast(msg) { document.getElementById('toast').textContent = msg; }
function togglePreview() {
  previewOn = !previewOn;
  document.getElementById('btnPreview').textContent = previewOn ? 'Preview: ON' : 'Preview: OFF';
  document.getElementById('vf').style.display = previewOn ? 'block' : 'none';
  document.getElementById('vfOff').style.display = previewOn ? 'none' : 'block';
  if (previewOn) pumpPreview();
}
function pumpPreview() {
  if (!previewOn) return;
  const img = document.getElementById('vf');
  const next = new Image();
  next.onload = function() { img.src = next.src; if (previewOn) setTimeout(pumpPreview, 250); };
  next.onerror = function() { if (previewOn) setTimeout(pumpPreview, 800); };
  next.src = '/api/preview.jpg?t=' + Date.now();
}
async function pollStatus() {
  try {
    const r = await fetch('/api/status');
    const d = await r.json();
    const t = d.tether || {};
    const h = d.health || {};
    const s = d.settings || {};
    const live = !!t.videoStreaming;
    const badge = document.getElementById('stateBadge');
    badge.textContent = live ? ('LIVE ' + (t.currentBitrateMbps || t.bitrateMbps || 0) + 'M') : 'STANDBY';
    badge.className = live ? 'badge live' : 'badge';
    const bRec = document.getElementById('btnRec');
    bRec.textContent = live ? 'STOP REC' : 'START REC';
    bRec.className = live ? 'btn-rec live' : 'btn-rec';
    document.getElementById('btnBlackout').textContent = t.oledBlackout ? 'Wake OLED' : 'OLED Blackout';

    const bat = h.batteryPercent !== undefined ? (h.batteryPercent + '% ' + (h.powerSource || '')) : '--';
    const batEl = document.getElementById('vBat');
    batEl.textContent = bat;
    batEl.className = (h.batteryPercent !== undefined && h.batteryPercent <= 15) ? 'v hot' : 'v';

    const temp = h.tempC !== undefined ? Number(h.tempC).toFixed(1) + '°C' : '--°C';
    const tempEl = document.getElementById('vTemp');
    tempEl.textContent = temp;
    tempEl.className = h.tempC >= 45 ? 'v hot' : (h.tempC >= 41 ? 'v warn' : 'v');

    document.getElementById('vShots').textContent = (d.mediaCount || 0) + ' / ' + (t.droppedVideoFrames || 0);

    syncing = true;
    document.getElementById('selRecPreset').value = s.activePreset || '';
    if (t.profile) document.getElementById('selProfile').value = t.profile;
    document.getElementById('selEis').value = s.videoStabilization ? '1' : '0';
    document.getElementById('selMono').value = s.monochromeMode ? '1' : '0';
    document.getElementById('selTorch').value = s.torchEnabled ? '1' : '0';
    document.getElementById('selIso').value = s.manualIso || 0;
    document.getElementById('selExp').value = s.manualExposureNs || 0;
    syncing = false;
  } catch (e) {
    setToast('Reconnecting to PureView 9...');
  }
}
async function toggleRec() {
  const r = await fetch('/watch/toggle-rec', {method:'POST'});
  setToast(await r.text());
  pollStatus();
}
async function fireShutter() {
  const r = await fetch('/watch/shutter', {method:'POST'});
  setToast(await r.text());
  setTimeout(pollStatus, 600);
}
async function toggleBlackout() {
  const r = await fetch('/watch/blackout', {method:'POST'});
  setToast(await r.text());
  pollStatus();
}
async function applyRecPreset() {
  if (syncing) return;
  const preset = document.getElementById('selRecPreset').value;
  if (!preset) return;
  await fetch('/api/preset', {
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body:JSON.stringify({preset:preset})
  });
  setToast('Preset -> ' + preset);
  pollStatus();
}
async function applyProfile() {
  if (syncing) return;
  const prof = document.getElementById('selProfile').value;
  await fetch('/api/tether', {
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body:JSON.stringify({profile:prof})
  });
  setToast('Profile -> ' + prof);
  pollStatus();
}
async function pushCamSettings() {
  if (syncing) return;
  const iso = parseInt(document.getElementById('selIso').value, 10);
  const exp = parseInt(document.getElementById('selExp').value, 10);
  const eis = document.getElementById('selEis').value === '1';
  const mono = document.getElementById('selMono').value === '1';
  const torch = document.getElementById('selTorch').value === '1';
  await fetch('/api/settings', {
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body:JSON.stringify({
      videoStabilization: eis,
      monochromeMode: mono,
      torchEnabled: torch,
      manualIso: iso > 0 ? iso : null,
      manualExposureNs: exp > 0 ? exp : null
    })
  });
  setToast('Updated (EIS:' + (eis ? 'ON' : 'OFF') + (mono ? ' B&W' : '') + (torch ? ' TORCH' : '') + ')');
}
pollStatus();
setInterval(pollStatus, 2000);
</script>
</body>
</html>"""
    }

    private fun formatWatchStatusLine(): String {
        val t = bridge.getTetherStreamStatus()
        val h = bridge.getDeviceHealthJson()
        val s = bridge.getCurrentSettings()
        val live = t.optBoolean("videoStreaming", false)
        val prof = t.optString("profile", "usb-studio")
        val mbps = t.optInt("currentBitrateMbps", t.optInt("bitrateMbps", 0))
        val drops = t.optLong("droppedVideoFrames", 0L)
        val bat = h.optInt("batteryPercent", -1)
        val pwr = h.optString("powerSource", "")
        val temp = h.optDouble("tempC", -1.0)
        val shots = bridge.listMediaFiles().size
        val eisSuffix = if (s.videoStabilization) " EIS" else ""

        val statePart = if (live) "LIVE [$prof ${mbps}M D:$drops$eisSuffix]" else "IDLE [$prof$eisSuffix]"
        val tempPart = if (temp >= 0.0) {
            val hotTag = if (temp >= 45.0) " HOT!" else ""
            String.format("%.1fC%s", temp, hotTag)
        } else ""
        val batPart = if (bat >= 0) "$bat%${if (pwr.isNotEmpty()) "($pwr)" else ""}" else ""
        return listOf(statePart, tempPart, batPart, "$shots shots")
            .filter { it.isNotEmpty() }
            .joinToString(" | ")
    }
}
