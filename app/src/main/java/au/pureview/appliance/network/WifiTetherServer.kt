package au.pureview.appliance.network

import android.util.Log
import au.pureview.appliance.camera.CaptureFormat
import au.pureview.appliance.camera.CaptureSettings
import au.pureview.appliance.camera.EngineMode
import au.pureview.appliance.camera.LightVendorPreset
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
 *                              Pro ISO/Shutter/Mode Controls, RAW DNG + JPEG Gallery, ASIC Probe)
 *  - `GET /api/preview.jpg`  — Live low-latency JPEG frame from the camera viewfinder
 *  - `GET /api/status`       — Current camera settings, shot count, and sync status
 *  - `POST /api/capture`     — Fires remote shutter
 *  - `POST /api/settings`    — Updates ISO, shutter speed, engine mode, format, or Light preset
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
                    put("uploadQueued", queued)
                    put("uploadSynced", synced)
                    put("mediaCount", bridge.listMediaFiles().size)
                    put("tether", bridge.getTetherStreamStatus())
                }
                writeJsonResponse(out, 200, json)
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
                manualIso = iso,
                manualExposureNs = expNs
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
    document.getElementById('statusBadge').textContent =
      s.engineLabel + ' | ' + s.formatLabel + ' | Shots: ' + d.mediaCount + ' | Synced: ' + d.uploadSynced;
    syncingUi = true;
    document.getElementById('selMode').value = s.engineMode;
    document.getElementById('selPreset').value = s.lightPreset;
    document.getElementById('selFormat').value = s.format;
    document.getElementById('selIso').value = s.manualIso || 0;
    document.getElementById('selExp').value = s.manualExposureNs || 0;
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
      manualIso: iso > 0 ? iso : null,
      manualExposureNs: exp > 0 ? exp : null
    })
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
    }
}
