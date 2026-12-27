package au.pureview.appliance.ui

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.app.admin.DevicePolicyManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.hardware.camera2.CameraManager
import android.net.wifi.WifiManager
import android.os.BatteryManager
import android.os.Bundle
import android.provider.Settings
import android.view.KeyEvent
import android.view.TextureView
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import au.pureview.appliance.R
import au.pureview.appliance.admin.ApplianceDeviceAdminReceiver
import au.pureview.appliance.camera.CaptureFormat
import au.pureview.appliance.camera.CaptureSettings
import au.pureview.appliance.camera.EngineMode
import au.pureview.appliance.camera.FastCamera2Engine
import au.pureview.appliance.camera.HybridLightPipeline
import au.pureview.appliance.camera.LightVendorBridge
import au.pureview.appliance.camera.LightVendorPreset
import au.pureview.appliance.input.BluetoothShutterController
import au.pureview.appliance.network.ApplianceNetworkService
import au.pureview.appliance.network.AutoUploadManager
import au.pureview.appliance.network.WifiTetherServer
import au.pureview.appliance.sensor.RigSensorHub
import au.pureview.appliance.stream.ImuGyroStreamer
import au.pureview.appliance.stream.TetherStreamServer
import au.pureview.appliance.stream.TetherVideoEncoder
import org.json.JSONObject
import java.io.File

/**
 * Purpose-Built Camera Appliance Launcher & Controller for Nokia 9 PureView (`AOP_sprout`).
 *
 * Serves simultaneously as:
 *  - The OS `HOME` Launcher & optional LockTask Kiosk activity (no clutter, instant viewfinder boot)
 *  - Direct Light ASIC Vendor-Tag Camera2 controller + Zero-Lag Manual Pro Camera2 engine
 *  - Hybrid 5-Camera Light hot-folder DNG ingestor + Wireless Studio (`:8080`) + Auto-Upload + BT Shutter
 *  - Tethered USB-C / 5GHz GPU Sensor-Head (`PV9S` `:9095` hardware HEVC/H.264 + RAM RAW16 + IMU + OLED blackout)
 */
class MainActivity : Activity() {

    private lateinit var cameraManager: CameraManager
    private lateinit var vendorBridge: LightVendorBridge
    private lateinit var cameraEngine: FastCamera2Engine
    private lateinit var hybridPipeline: HybridLightPipeline
    private lateinit var autoUploader: AutoUploadManager
    private lateinit var tetherServer: WifiTetherServer
    private lateinit var pv9sServer: TetherStreamServer
    private lateinit var videoEncoder: TetherVideoEncoder
    private lateinit var imuStreamer: ImuGyroStreamer
    private lateinit var rigSensorHub: RigSensorHub
    private val btShutter = BluetoothShutterController()

    private lateinit var viewfinderTexture: TextureView
    private lateinit var histogramView: HistogramView
    private lateinit var txtStatusHud: TextView
    private lateinit var txtNetworkBadge: TextView
    private lateinit var txtLastCapture: TextView
    private lateinit var connectivityPanel: ScrollView
    private lateinit var txtWifiDetails: TextView
    private lateinit var txtBluetoothDetails: TextView
    private lateinit var txtTetherStreamDetails: TextView
    private lateinit var editUploadUrl: EditText
    private lateinit var oledBlackoutOverlay: View

    private lateinit var btnEngineMode: Button
    private lateinit var btnAsicPreset: Button
    private lateinit var btnFormat: Button
    private lateinit var btnCameraNode: Button
    private lateinit var btnIso: Button
    private lateinit var btnShutterSpeed: Button
    private lateinit var btnFocus: Button
    private lateinit var btnEvBurst: Button
    private lateinit var btnInterval: Button
    private lateinit var btnToggleServer: Button
    private lateinit var btnToggleBtShutter: Button
    private lateinit var btnToggleTetherStream: Button
    private lateinit var btnToggleRawOffload: Button

    private var settings = CaptureSettings()
    private var sessionShotCount = 0
    private var oledBlackoutActive = false
    private var tetherStreamConfig = TetherVideoEncoder.Config()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        engageImmersiveFullscreen()
        setContentView(R.layout.activity_main)

        cameraManager = getSystemService(Context.CAMERA_SERVICE) as CameraManager
        vendorBridge = LightVendorBridge(cameraManager)
        cameraEngine = FastCamera2Engine(this, cameraManager, vendorBridge)
        hybridPipeline = HybridLightPipeline(this)
        autoUploader = AutoUploadManager(this)
        pv9sServer = TetherStreamServer(
            port = TetherStreamServer.DEFAULT_PORT,
            onClientConnected = { videoEncoder.requestKeyFrame() },
            onClientCountChanged = { runOnUiThread { refreshTetherUi() } },
            onQueuePressure = { fillRatio -> videoEncoder.onTransportQueuePressure(fillRatio) }
        )
        videoEncoder = TetherVideoEncoder(pv9sServer)
        imuStreamer = ImuGyroStreamer(this, pv9sServer)
        rigSensorHub = RigSensorHub(this)
        cameraEngine.rawOffloadSink = { bytes, tsNs ->
            pv9sServer.publishMetadata(JSONObject().put("scanPose", rigSensorHub.toJson()))
            pv9sServer.publishRawDng(bytes, tsNs)
        }

        tetherServer = WifiTetherServer(port = 8080, bridge = object : WifiTetherServer.ServerBridge {
            override fun getPreviewJpeg(): ByteArray? = cameraEngine.capturePreviewJpegBytes()
            override fun triggerRemoteShutter(): Boolean {
                runOnUiThread { performShutterAction() }
                return true
            }
            override fun getCurrentSettings(): CaptureSettings = settings
            override fun applyRemoteSettings(updated: CaptureSettings) {
                runOnUiThread {
                    settings = updated
                    cameraEngine.updateSettings(settings)
                    refreshControlLabels()
                }
            }
            override fun listMediaFiles(): List<File> = hybridPipeline.listRecentCaptures()
            override fun getProbeJson(): JSONObject = vendorBridge.buildProbeReportJson()
            override fun getUploadStats(): Pair<Int, Int> =
                autoUploader.getQueuedCount() to autoUploader.getCompletedCount()
            override fun getTetherStreamStatus(): JSONObject = buildTetherStatusJson()
            override fun configureTetherStream(payload: JSONObject): JSONObject {
                runOnUiThread { applyTetherConfigPayload(payload) }
                return buildTetherStatusJson()
            }
            override fun getDeviceHealthJson(): JSONObject = buildDeviceHealthJson()
            override fun toggleTetherRecording(): JSONObject {
                val wantStart = !videoEncoder.isRunning
                runOnUiThread {
                    if (wantStart) {
                        startTetherVideoStream(tetherStreamConfig)
                        setOledBlackout(true)
                    } else {
                        stopTetherVideoStream()
                        setOledBlackout(false)
                    }
                }
                return buildTetherStatusJson().put("videoStreaming", wantStart)
            }
            override fun toggleOledBlackout(): Boolean {
                val next = !oledBlackoutActive
                runOnUiThread { setOledBlackout(next) }
                return next
            }
            override fun launchStockFiveCamera(): Boolean {
                var ok = false
                runOnUiThread {
                    ok = hybridPipeline.launchStockFiveCameraEngine()
                    if (ok) {
                        txtStatusHud.text = "Stock 5-Cam launched — LRI + DNG interceptor armed"
                        pv9sServer.publishMetadata(JSONObject().put("status", "Stock 5-Cam active — LRI interceptor armed"))
                    }
                }
                return true
            }
            override fun getSensorsJson(): JSONObject = rigSensorHub.toJson()
            override fun configureSensors(payload: JSONObject): JSONObject {
                rigSensorHub.applyConfig(payload)
                return rigSensorHub.toJson()
            }
            override fun isVideoStabilizationSupported(): Boolean = cameraEngine.isVideoStabilizationSupported()
        })

        bindViews()
        wireCallbacks()
        rigSensorHub.start()
        ensurePermissionsAndStart()
        maybeEngageKioskLockTask()
    }

    private fun bindViews() {
        viewfinderTexture = findViewById(R.id.viewfinderTexture)
        histogramView = findViewById(R.id.histogramView)
        txtStatusHud = findViewById(R.id.txtStatusHud)
        txtNetworkBadge = findViewById(R.id.txtNetworkBadge)
        txtLastCapture = findViewById(R.id.txtLastCapture)
        connectivityPanel = findViewById(R.id.connectivityPanel)
        txtWifiDetails = findViewById(R.id.txtWifiDetails)
        txtBluetoothDetails = findViewById(R.id.txtBluetoothDetails)
        txtTetherStreamDetails = findViewById(R.id.txtTetherStreamDetails)
        editUploadUrl = findViewById(R.id.editUploadUrl)
        oledBlackoutOverlay = findViewById(R.id.oledBlackoutOverlay)

        btnEngineMode = findViewById(R.id.btnEngineMode)
        btnAsicPreset = findViewById(R.id.btnAsicPreset)
        btnFormat = findViewById(R.id.btnFormat)
        btnCameraNode = findViewById(R.id.btnCameraNode)
        btnIso = findViewById(R.id.btnIso)
        btnShutterSpeed = findViewById(R.id.btnShutterSpeed)
        btnFocus = findViewById(R.id.btnFocus)
        btnEvBurst = findViewById(R.id.btnEvBurst)
        btnInterval = findViewById(R.id.btnInterval)
        btnToggleServer = findViewById(R.id.btnToggleServer)
        btnToggleBtShutter = findViewById(R.id.btnToggleBtShutter)
        btnToggleTetherStream = findViewById(R.id.btnToggleTetherStream)
        btnToggleRawOffload = findViewById(R.id.btnToggleRawOffload)

        editUploadUrl.setText(autoUploader.endpointUrl)

        findViewById<Button>(R.id.btnShutter).setOnClickListener { performShutterAction() }
        findViewById<Button>(R.id.btnStockFiveCam).setOnClickListener {
            if (!hybridPipeline.launchStockFiveCameraEngine()) {
                Toast.makeText(this, "com.hmdglobal.camera2 not found on device", Toast.LENGTH_SHORT).show()
            } else {
                txtStatusHud.text = "Stock 5-Cam active — Hot-Folder DNG watcher armed"
            }
        }

        btnEngineMode.setOnClickListener { cycleEngineMode() }
        btnAsicPreset.setOnClickListener { cycleAsicPreset() }
        btnAsicPreset.setOnLongClickListener {
            showAsicInspectorDialog()
            true
        }
        btnFormat.setOnClickListener { cycleFormat() }
        btnCameraNode.setOnClickListener { cycleCameraNode() }

        btnIso.setOnClickListener { cycleIso() }
        btnShutterSpeed.setOnClickListener { cycleShutterSpeed() }
        btnFocus.setOnClickListener { cycleFocusDistance() }
        btnEvBurst.setOnClickListener { cycleEvAndBurst() }
        btnInterval.setOnClickListener { cycleIntervalometer() }

        findViewById<Button>(R.id.btnConnections).setOnClickListener {
            refreshConnectivityStatus()
            connectivityPanel.visibility =
                if (connectivityPanel.visibility == View.VISIBLE) View.GONE else View.VISIBLE
        }
        findViewById<Button>(R.id.btnCloseDrawer).setOnClickListener {
            connectivityPanel.visibility = View.GONE
        }

        findViewById<Button>(R.id.btnOpenWifiSettings).setOnClickListener {
            startActivity(Intent(Settings.ACTION_WIFI_SETTINGS))
        }
        btnToggleServer.setOnClickListener {
            if (tetherServer.isRunning) {
                tetherServer.stop()
            } else {
                tetherServer.start()
            }
            refreshConnectivityStatus()
        }

        findViewById<Button>(R.id.btnSaveUploadUrl).setOnClickListener {
            val url = editUploadUrl.text.toString().trim()
            autoUploader.endpointUrl = url
            autoUploader.isEnabled = url.isNotEmpty()
            val msg = if (url.isNotEmpty()) "Auto-Upload enabled -> $url" else "Auto-Upload disabled"
            Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
            refreshShotAndSyncCounter()
        }
        findViewById<Button>(R.id.btnSyncRecentNow).setOnClickListener {
            val latest = hybridPipeline.listRecentCaptures(limit = 2)
            if (latest.isEmpty()) {
                Toast.makeText(this, "No recent DNG/JPEG captures found", Toast.LENGTH_SHORT).show()
            } else {
                latest.forEach { autoUploader.enqueueNow(it) }
                Toast.makeText(this, "Queued ${latest.size} recent file(s) for Wi-Fi upload", Toast.LENGTH_SHORT).show()
            }
        }

        findViewById<Button>(R.id.btnOpenBtSettings).setOnClickListener {
            startActivity(Intent(Settings.ACTION_BLUETOOTH_SETTINGS))
        }
        btnToggleBtShutter.setOnClickListener {
            btShutter.enabled = !btShutter.enabled
            btnToggleBtShutter.text = if (btShutter.enabled) "BT Shutter: ON" else "BT Shutter: OFF"
        }

        findViewById<Button>(R.id.btnInspectAsic).setOnClickListener { showAsicInspectorDialog() }
        findViewById<Button>(R.id.btnReloadProfile).setOnClickListener {
            val loaded = vendorBridge.loadExternalProfileIfPresent()
            val outFile = try {
                vendorBridge.exportProbeToDisk()
            } catch (_: Exception) {
                null
            }
            val msg = buildString {
                append(if (loaded != null) "Loaded light_vendor_profile.json. " else "No external profile yet. ")
                if (outFile != null) append("Exported probe -> ${outFile.name}")
            }
            Toast.makeText(this, msg, Toast.LENGTH_LONG).show()
        }

        btnToggleTetherStream.setOnClickListener {
            if (videoEncoder.isRunning) {
                stopTetherVideoStream()
            } else {
                startTetherVideoStream(tetherStreamConfig)
            }
        }
        btnToggleRawOffload.setOnClickListener {
            cameraEngine.tetherRawOffloadOnly = !cameraEngine.tetherRawOffloadOnly
            refreshTetherUi()
        }
        findViewById<Button>(R.id.btnOledBlackout).setOnClickListener {
            connectivityPanel.visibility = View.GONE
            setOledBlackout(true)
        }
        oledBlackoutOverlay.setOnLongClickListener {
            setOledBlackout(false)
            true
        }

        refreshControlLabels()
        refreshTetherUi()
    }

    private fun wireCallbacks() {
        cameraEngine.listener = object : FastCamera2Engine.Listener {
            override fun onStatusMessage(message: String) {
                txtStatusHud.text = message
                if (pv9sServer.connectedClientCount > 0) {
                    pv9sServer.publishMetadata(JSONObject().put("status", message))
                }
            }

            override fun onCaptureSaved(file: File, mimeType: String, vendorTagsSummary: String) {
                sessionShotCount++
                val mb = String.format("%.1fMB", file.length() / (1024.0 * 1024.0))
                txtStatusHud.text = "Saved ${file.name} ($mb | $vendorTagsSummary)"
                autoUploader.enqueueIfEnabled(file)
                refreshShotAndSyncCounter()
            }

            override fun onHistogramUpdated(bins64: IntArray) {
                histogramView.updateBins(bins64)
            }

            override fun onIntervalProgress(captured: Int, total: Int, active: Boolean) {
                btnInterval.text = if (active) "TL $captured/$total" else if (settings.intervalSeconds > 0) {
                    "${settings.intervalSeconds}s x${settings.intervalTotalFrames}"
                } else "INTVL OFF"
            }
        }

        hybridPipeline.listener = object : HybridLightPipeline.IngestListener {
            override fun onBackgroundMediaIngested(file: File, isRawDng: Boolean, histogram64: IntArray?) {
                // Avoid double-counting files written directly by FastCamera2Engine in DCIM/PureView
                if (file.parentFile?.name == "Camera") {
                    sessionShotCount++
                    val kind = if (isRawDng) "5-Cam Light DNG" else "5-Cam Light JPG"
                    val mb = String.format("%.1fMB", file.length() / (1024.0 * 1024.0))
                    txtStatusHud.text = "Ingested $kind: ${file.name} ($mb)"
                    autoUploader.enqueueIfEnabled(file)
                    refreshShotAndSyncCounter()
                }
                if (histogram64 != null) {
                    histogramView.updateBins(histogram64)
                }
            }

            override fun onLightLriIntercepted(stagedFile: File, originalName: String, sizeBytes: Long) {
                val mb = String.format("%.1fMB", sizeBytes / (1024.0 * 1024.0))
                val deletePhoneCopy = cameraEngine.tetherRawOffloadOnly
                pv9sServer.publishMetadata(JSONObject().put("scanPose", rigSensorHub.toJson()))
                val streamed = pv9sServer.publishLightLriFile(
                    file = stagedFile,
                    timestampNs = System.nanoTime(),
                    deleteAfterSend = deletePhoneCopy
                )
                if (streamed) {
                    val msg = "Intercepted 5-Cam LRI $originalName ($mb) -> streaming to Host GPU"
                    txtStatusHud.text = msg
                    pv9sServer.publishMetadata(JSONObject().put("status", msg))
                } else {
                    txtStatusHud.text = "Saved 5-Cam LRI $originalName ($mb) -> PureViewAppliance/lri_stage"
                    autoUploader.enqueueIfEnabled(stagedFile)
                }
                refreshShotAndSyncCounter()
            }
        }

        rigSensorHub.listener = object : RigSensorHub.RigEventListener {
            override fun onMagneticTriggerFired(deltaUt: Float, slot: String) {
                runOnUiThread {
                    val msg = String.format("MAG RIG TRIGGER (+%.0fuT | %s)", deltaUt, slot)
                    txtStatusHud.text = msg
                    pv9sServer.publishMetadata(JSONObject().put("status", msg))
                    performShutterAction()
                }
            }

            override fun onWaveToShootFired() {
                runOnUiThread {
                    val msg = "PROX WAVE-TO-SHOOT TRIGGERED"
                    txtStatusHud.text = msg
                    pv9sServer.publishMetadata(JSONObject().put("status", msg))
                    performShutterAction()
                }
            }
        }

        autoUploader.listener = object : AutoUploadManager.Listener {
            override fun onUploadStateChanged(queued: Int, completed: Int, lastError: String?) {
                refreshShotAndSyncCounter()
                if (lastError != null) {
                    txtStatusHud.text = "Wi-Fi Sync warn: $lastError"
                }
            }
        }
    }

    private fun performShutterAction() {
        if (settings.engineMode == EngineMode.HYBRID_STOCK_5CAM) {
            if (!hybridPipeline.launchStockFiveCameraEngine()) {
                // Fallback to direct Camera2 capture if stock app isn't present
                cameraEngine.triggerShutter()
            }
        } else {
            cameraEngine.triggerShutter()
        }
    }

    private fun cycleEngineMode() {
        val modes = EngineMode.values()
        val next = modes[(modes.indexOf(settings.engineMode) + 1) % modes.size]
        settings = settings.copy(engineMode = next)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleAsicPreset() {
        val presets = LightVendorPreset.values()
        val next = presets[(presets.indexOf(settings.lightPreset) + 1) % presets.size]
        settings = settings.copy(lightPreset = next)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleFormat() {
        val formats = CaptureFormat.values()
        val next = formats[(formats.indexOf(settings.format) + 1) % formats.size]
        settings = settings.copy(format = next)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleCameraNode() {
        val nodes = vendorBridge.getCachedNodes()
        if (nodes.isEmpty()) return
        val curIdx = nodes.indexOfFirst { it.id == settings.cameraId }.coerceAtLeast(0)
        val nextNode = nodes[(curIdx + 1) % nodes.size]
        settings = settings.copy(cameraId = nextNode.id)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleIso() {
        val list = CaptureSettings.ISO_CHOICES
        val next = list[(list.indexOf(settings.manualIso) + 1) % list.size]
        settings = settings.copy(manualIso = next)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleShutterSpeed() {
        val list = CaptureSettings.SHUTTER_CHOICES_NS
        val curIdx = list.indexOfFirst { it.second == settings.manualExposureNs }.coerceAtLeast(0)
        val next = list[(curIdx + 1) % list.size]
        settings = settings.copy(manualExposureNs = next.second)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleFocusDistance() {
        val steps: List<Float?> = listOf(null, 0.0f, 0.5f, 1.5f, 3.0f, 7.0f)
        val curIdx = steps.indexOf(settings.manualFocusDiopters).coerceAtLeast(0)
        val next = steps[(curIdx + 1) % steps.size]
        settings = settings.copy(manualFocusDiopters = next)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleEvAndBurst() {
        val combos = listOf(0 to 1, -2 to 1, 2 to 1, 0 to 3, 0 to 5)
        val curIdx = combos.indexOf(settings.exposureCompensationSteps to settings.burstCount).coerceAtLeast(0)
        val (ev, burst) = combos[(curIdx + 1) % combos.size]
        settings = settings.copy(exposureCompensationSteps = ev, burstCount = burst)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun cycleIntervalometer() {
        if (settings.intervalSeconds > 0) {
            cameraEngine.stopIntervalometer()
        }
        val presets = listOf(0 to 0, 2 to 30, 5 to 60, 10 to 120)
        val curIdx = presets.indexOf(settings.intervalSeconds to settings.intervalTotalFrames).coerceAtLeast(0)
        val (sec, total) = presets[(curIdx + 1) % presets.size]
        settings = settings.copy(intervalSeconds = sec, intervalTotalFrames = total)
        cameraEngine.updateSettings(settings)
        refreshControlLabels()
    }

    private fun refreshControlLabels() {
        btnEngineMode.text = when (settings.engineMode) {
            EngineMode.LIGHT_5CAM_DIRECT -> "5-CAM ASIC"
            EngineMode.FAST_CAMERA2_PRO -> "FAST PRO"
            EngineMode.HYBRID_STOCK_5CAM -> "HYBRID DNG"
        }
        btnAsicPreset.text = settings.lightPreset.label
        btnFormat.text = settings.format.label
        btnCameraNode.text = "CAM ${settings.cameraId}"
        btnIso.text = settings.manualIso?.let { "ISO $it" } ?: "ISO AUTO"
        btnShutterSpeed.text = "S ${CaptureSettings.formatShutter(settings.manualExposureNs)}"
        btnFocus.text = when (val f = settings.manualFocusDiopters) {
            null -> "AF CONT"
            0.0f -> "MF INF"
            else -> "MF ${f}D"
        }
        val evSign = if (settings.exposureCompensationSteps > 0) "+${settings.exposureCompensationSteps}"
        else settings.exposureCompensationSteps.toString()
        btnEvBurst.text = "EV $evSign | ${settings.burstCount}x"
        btnInterval.text = if (settings.intervalSeconds > 0) {
            "${settings.intervalSeconds}s x${settings.intervalTotalFrames}"
        } else {
            "INTVL OFF"
        }
    }

    private fun refreshShotAndSyncCounter() {
        val q = autoUploader.getQueuedCount()
        val s = autoUploader.getCompletedCount()
        val suffix = if (q > 0) " ($q q)" else ""
        txtLastCapture.text = "$sessionShotCount shots\nSync: $s$suffix"
    }

    private fun refreshConnectivityStatus() {
        val ip = ApplianceNetworkService.detectWifiIpv4(this)
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        @Suppress("DEPRECATION")
        val ssid = wm?.connectionInfo?.ssid?.trim('"')?.takeIf { it != "<unknown ssid>" } ?: "Connected"

        if (ip != null && tetherServer.isRunning) {
            txtNetworkBadge.text = "http://$ip:${tetherServer.port}"
            txtWifiDetails.text = "Wi-Fi: $ssid | Studio: http://$ip:${tetherServer.port}"
        } else if (ip != null) {
            txtNetworkBadge.text = "Wi-Fi $ip (Server OFF)"
            txtWifiDetails.text = "Wi-Fi: $ssid ($ip) | Studio OFF"
        } else {
            txtNetworkBadge.text = "Wi-Fi Offline"
            txtWifiDetails.text = "Wi-Fi: Disconnected"
        }
        btnToggleServer.text = if (tetherServer.isRunning) "Web Studio: ON" else "Web Studio: OFF"
        txtBluetoothDetails.text = btShutter.describeBluetoothStatus()
    }

    private fun showAsicInspectorDialog() {
        val nodes = vendorBridge.refreshProbe()
        val exported = try {
            vendorBridge.exportProbeToDisk().absolutePath
        } catch (e: Exception) {
            "export skipped (${e.message})"
        }
        val summary = buildString {
            appendLine("Device: ${android.os.Build.MODEL} (${android.os.Build.DEVICE})")
            appendLine("External Profile: ${LightVendorBridge.getProfileFile().exists()}")
            appendLine("Saved JSON: $exported")
            appendLine()
            for (n in nodes) {
                val hid = if (n.isHiddenProbe) " [HIDDEN-ID]" else ""
                appendLine("Camera ID ${n.id}$hid (${n.facing}, ${n.hardwareLevel})")
                appendLine("  RAW: ${n.supportsRaw} (${n.maxRawSize ?: "-"}) | MultiCam: ${n.isLogicalMultiCam} ${n.physicalIds}")
                appendLine("  Vendor Request Keys: ${n.vendorRequestKeys.size}")
                n.vendorRequestKeys.take(12).forEach { vk ->
                    appendLine("    - ${vk.name}")
                }
                if (n.vendorRequestKeys.size > 12) {
                    appendLine("    ... (+${n.vendorRequestKeys.size - 12} more in JSON / Web Studio)")
                }
                appendLine()
            }
        }
        AlertDialog.Builder(this)
            .setTitle("Camera2 & Light ASIC Probe")
            .setMessage(summary)
            .setPositiveButton("OK", null)
            .show()
    }

    private fun ensurePermissionsAndStart() {
        val required = arrayOf(
            Manifest.permission.CAMERA,
            Manifest.permission.READ_EXTERNAL_STORAGE,
            Manifest.permission.WRITE_EXTERNAL_STORAGE,
            Manifest.permission.ACCESS_FINE_LOCATION
        )
        val missing = required.filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isNotEmpty()) {
            requestPermissions(missing.toTypedArray(), REQ_PERMISSIONS)
        } else {
            startSubsystems()
        }
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQ_PERMISSIONS) {
            startSubsystems()
        }
    }

    private fun startSubsystems() {
        vendorBridge.refreshProbe()
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            cameraEngine.start(viewfinderTexture, settings)
        }
        hybridPipeline.startWatching()
        tetherServer.start()
        pv9sServer.start()
        try {
            startForegroundService(Intent(this, ApplianceNetworkService::class.java))
        } catch (_: Throwable) {}
        refreshConnectivityStatus()
        refreshTetherUi()
    }

    private fun startTetherVideoStream(config: TetherVideoEncoder.Config) {
        tetherStreamConfig = config
        pv9sServer.start()
        val surf = videoEncoder.start(config, cameraId = settings.cameraId)
        if (surf != null) {
            cameraEngine.setTetherVideoSurface(surf)
            imuStreamer.start()
            val codecName = if (config.useHevc) "HEVC" else "H.264"
            txtStatusHud.text = "PV9S :${pv9sServer.port} LIVE ($codecName ${config.width}x${config.height}@${config.fps})"
        } else {
            txtStatusHud.text = "PV9S hardware encoder failed to start"
        }
        refreshTetherUi()
    }

    private fun stopTetherVideoStream() {
        imuStreamer.stop()
        cameraEngine.setTetherVideoSurface(null)
        videoEncoder.stop()
        refreshTetherUi()
    }

    private fun setOledBlackout(enabled: Boolean) {
        oledBlackoutActive = enabled
        cameraEngine.pauseUiHistogram = enabled
        oledBlackoutOverlay.visibility = if (enabled) View.VISIBLE else View.GONE
        val stealth = settings.activePreset == "lowlight-close-stealth" ||
            settings.activePreset == "security-night-close"
        findViewById<View>(R.id.txtBlackoutHint)?.visibility =
            if (enabled && stealth) View.GONE else View.VISIBLE
        val lp = window.attributes
        lp.screenBrightness = if (enabled) 0.01f else WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
        window.attributes = lp
        refreshTetherUi()
    }

    private fun buildDeviceHealthJson(): JSONObject {
        val intent = registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        val level = intent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = intent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
        val pct = if (level >= 0 && scale > 0) (level * 100) / scale else -1
        val tempTenths = intent?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, -1) ?: -1
        val tempC = if (tempTenths >= 0) tempTenths / 10.0 else -1.0
        val plugged = intent?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0
        val powerSource = when {
            (plugged and BatteryManager.BATTERY_PLUGGED_USB) != 0 -> "USB"
            (plugged and BatteryManager.BATTERY_PLUGGED_AC) != 0 -> "AC"
            (plugged and BatteryManager.BATTERY_PLUGGED_WIRELESS) != 0 -> "QI"
            else -> "BAT"
        }
        return JSONObject().apply {
            put("batteryPercent", pct)
            put("tempC", tempC)
            put("powerSource", powerSource)
        }
    }

    private fun buildTetherStatusJson(): JSONObject {
        val cfg = videoEncoder.activeConfig
        return JSONObject().apply {
            put("port", pv9sServer.port)
            put("serverRunning", pv9sServer.isRunning)
            put("videoStreaming", videoEncoder.isRunning)
            put("clients", pv9sServer.connectedClientCount)
            put("profile", cfg.profile.id)
            put("codec", if (cfg.useHevc) "hevc" else "h264")
            put("width", cfg.width)
            put("height", cfg.height)
            put("fps", cfg.fps)
            put("bitrateMbps", cfg.bitrateBps / 1_000_000)
            put("currentBitrateMbps", videoEncoder.getCurrentBitrateBps() / 1_000_000)
            put("adaptiveBitrate", cfg.adaptiveBitrate)
            put("rawOffloadOnly", cameraEngine.tetherRawOffloadOnly)
            put("oledBlackout", oledBlackoutActive)
            put("videoFramesSent", pv9sServer.getVideoFramesSent())
            put("droppedVideoFrames", pv9sServer.getDroppedVideoFrames())
            put("rawFramesSent", pv9sServer.getRawFramesSent())
            put("lriFramesSent", pv9sServer.getLriFramesSent())
            put("reliableQueueDepth", pv9sServer.getMaxReliableQueueDepth())
            put("bytesSent", pv9sServer.getTotalBytesSent())
        }
    }

    private fun applyTetherConfigPayload(payload: JSONObject) {
        if (payload.has("rawOffloadOnly")) {
            cameraEngine.tetherRawOffloadOnly = payload.optBoolean("rawOffloadOnly", false)
        }
        if (payload.has("oledBlackout")) {
            setOledBlackout(payload.optBoolean("oledBlackout", false))
        }
        val wantStream = if (payload.has("videoStreaming")) {
            payload.optBoolean("videoStreaming", videoEncoder.isRunning)
        } else {
            videoEncoder.isRunning
        }
        val baseProfile = TetherVideoEncoder.TransportProfile.fromId(payload.optString("profile", ""))
            ?: tetherStreamConfig.profile
        val baseCfg = if (payload.has("profile")) baseProfile.toConfig() else tetherStreamConfig

        val newCfg = TetherVideoEncoder.Config(
            profile = baseProfile,
            width = payload.optInt("width", baseCfg.width).coerceIn(640, 3840),
            height = payload.optInt("height", baseCfg.height).coerceIn(480, 2160),
            fps = payload.optInt("fps", baseCfg.fps).coerceIn(15, 60),
            bitrateBps = (payload.optInt("bitrateMbps", baseCfg.bitrateBps / 1_000_000)
                .coerceIn(4, 150)) * 1_000_000,
            minBitrateBps = baseCfg.minBitrateBps,
            useHevc = payload.optString("codec", if (baseCfg.useHevc) "hevc" else "h264")
                .equals("hevc", ignoreCase = true),
            adaptiveBitrate = payload.optBoolean("adaptiveBitrate", baseCfg.adaptiveBitrate)
        )
        if (wantStream) {
            if (!videoEncoder.isRunning || newCfg != tetherStreamConfig) {
                startTetherVideoStream(newCfg)
            }
        } else if (videoEncoder.isRunning) {
            stopTetherVideoStream()
        }
        refreshTetherUi()
    }

    private fun refreshTetherUi() {
        val clients = pv9sServer.connectedClientCount
        val cfg = videoEncoder.activeConfig
        val curMbps = videoEncoder.getCurrentBitrateBps() / 1_000_000
        val drops = pv9sServer.getDroppedVideoFrames()
        val state = if (videoEncoder.isRunning) {
            "LIVE [${cfg.profile.id}] ${cfg.width}x${cfg.height}@${cfg.fps} ${curMbps}Mbps | Drops:$drops | Clients:$clients"
        } else {
            "Standby [${tetherStreamConfig.profile.id}] | Clients: $clients"
        }
        txtTetherStreamDetails.text = "Tethered GPU Sensor-Head (:${pv9sServer.port}): $state"
        btnToggleTetherStream.text = if (videoEncoder.isRunning) "PV9S Video: ON" else "PV9S Video: OFF"
        btnToggleRawOffload.text = if (cameraEngine.tetherRawOffloadOnly) {
            "RAW: Host Only (0B)"
        } else {
            "RAW: Phone Disk"
        }
    }

    override fun onResume() {
        super.onResume()
        engageImmersiveFullscreen()
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            cameraEngine.start(viewfinderTexture, settings)
        }
        refreshConnectivityStatus()
        refreshTetherUi()
    }

    override fun onPause() {
        stopTetherVideoStream()
        cameraEngine.stop()
        super.onPause()
    }

    override fun onDestroy() {
        stopTetherVideoStream()
        rigSensorHub.stop()
        pv9sServer.stop()
        tetherServer.stop()
        hybridPipeline.stopWatching()
        autoUploader.shutdown()
        try {
            stopService(Intent(this, ApplianceNetworkService::class.java))
        } catch (_: Throwable) {}
        super.onDestroy()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent?): Boolean {
        return when (btShutter.onKeyDown(keyCode, event)) {
            BluetoothShutterController.Action.TRIGGER_SHUTTER -> {
                performShutterAction()
                true
            }
            BluetoothShutterController.Action.HALF_PRESS_FOCUS -> {
                txtStatusHud.text = "AF Locked"
                true
            }
            BluetoothShutterController.Action.CONSUMED_DEBOUNCED -> true
            BluetoothShutterController.Action.IGNORED -> super.onKeyDown(keyCode, event)
        }
    }

    @Deprecated("Appliance HOME launcher intentionally ignores accidental Back exits")
    override fun onBackPressed() {
        if (connectivityPanel.visibility == View.VISIBLE) {
            connectivityPanel.visibility = View.GONE
        }
        // As the dedicated Camera OS HOME launcher, ignore Back at root viewfinder
    }

    private fun maybeEngageKioskLockTask() {
        val dpm = getSystemService(Context.DEVICE_POLICY_SERVICE) as? DevicePolicyManager ?: return
        if (dpm.isDeviceOwnerApp(packageName)) {
            ApplianceDeviceAdminReceiver.configureLockTaskPackages(this)
            try {
                startLockTask()
            } catch (_: Throwable) {}
        }
    }

    private fun engageImmersiveFullscreen() {
        @Suppress("DEPRECATION")
        window.decorView.systemUiVisibility = (
            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                or View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                or View.SYSTEM_UI_FLAG_FULLSCREEN
            )
    }

    companion object {
        private const val REQ_PERMISSIONS = 101
    }
}
