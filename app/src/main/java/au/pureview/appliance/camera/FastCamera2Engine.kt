package au.pureview.appliance.camera

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.RectF
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CameraMetadata
import android.hardware.camera2.CaptureFailure
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.DngCreator
import android.hardware.camera2.TotalCaptureResult
import android.media.Image
import android.media.ImageReader
import android.media.MediaScannerConnection
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.Log
import android.util.Size
import android.view.Surface
import android.view.TextureView
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * High-speed Camera2 capture engine for Nokia 9 PureView (`AOP_sprout`).
 *
 * Powers both:
 *  - `FAST_CAMERA2_PRO` (zero-lag single-sensor RAW16 DNG + JPEG, manual ISO/shutter/focus,
 *    burst capture, and intervalometer timelapse)
 *  - `LIGHT_5CAM_DIRECT` (injects discovered Light Lux Capacitor ASIC vendor tags directly
 *    into the Camera2 capture request and logs HAL vendor result metadata)
 *  - Live low-latency JPEG preview frame extraction for the Wi-Fi Remote Viewfinder.
 */
class FastCamera2Engine(
    private val context: Context,
    private val cameraManager: CameraManager,
    val vendorBridge: LightVendorBridge
) {

    interface Listener {
        fun onStatusMessage(message: String)
        fun onCaptureSaved(file: File, mimeType: String, vendorTagsSummary: String)
        fun onHistogramUpdated(bins64: IntArray)
        fun onIntervalProgress(captured: Int, total: Int, active: Boolean)
    }

    var listener: Listener? = null

    private var cameraThread: HandlerThread? = null
    private var cameraHandler: Handler? = null
    private val mainHandler = Handler(Looper.getMainLooper())

    private var textureView: TextureView? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var activeCharacteristics: CameraCharacteristics? = null

    private var jpegReader: ImageReader? = null
    private var rawReader: ImageReader? = null
    private var previewSize: Size = Size(1920, 1080)

    @Volatile
    private var currentSettings: CaptureSettings = CaptureSettings()

    // Pending RAW image + TotalCaptureResult pairing for DngCreator
    private val rawLock = Any()
    private var latestRawImage: Image? = null
    private var latestCaptureResult: TotalCaptureResult? = null
    private var pendingRawStem: String? = null

    // Intervalometer state
    private val intervalActive = AtomicBoolean(false)
    private var intervalCaptured = 0
    private var intervalRunnable: Runnable? = null

    // Tethered Sensor-Head mode (USB-C / 5GHz Wi-Fi offload to NixOS GPU)
    @Volatile
    var tetherVideoSurface: Surface? = null
        private set

    @Volatile
    var tetherRawOffloadOnly: Boolean = false

    @Volatile
    var pauseUiHistogram: Boolean = false

    /** Optional hook that streams RAW16 DNG bytes straight from RAM over PV9S; return true if consumed. */
    var rawOffloadSink: ((dngBytes: ByteArray, timestampNs: Long) -> Boolean)? = null

    fun setTetherVideoSurface(surface: Surface?) {
        if (tetherVideoSurface === surface) return
        tetherVideoSurface = surface
        val tv = textureView
        if (cameraDevice != null && tv != null && tv.isAvailable) {
            cameraHandler?.post {
                try {
                    captureSession?.close()
                    captureSession = null
                } catch (_: Throwable) {}
                createCaptureSession()
            }
        }
    }

    fun start(view: TextureView, initialSettings: CaptureSettings) {
        textureView = view
        currentSettings = initialSettings
        if (cameraThread == null) {
            cameraThread = HandlerThread("PureViewCamera2Thread").apply {
                start()
                cameraHandler = Handler(looper)
            }
        }
        if (view.isAvailable) {
            openCamera(view.width, view.height)
        } else {
            view.surfaceTextureListener = surfaceListener
        }
    }

    fun stop() {
        stopIntervalometer()
        closeCamera()
        cameraThread?.quitSafely()
        cameraThread = null
        cameraHandler = null
    }

    fun getSettings(): CaptureSettings = currentSettings

    fun updateSettings(newSettings: CaptureSettings) {
        val reopenNeeded = newSettings.cameraId != currentSettings.cameraId ||
            newSettings.format.saveRaw != currentSettings.format.saveRaw
        currentSettings = newSettings
        if (reopenNeeded) {
            val tv = textureView
            closeCamera()
            if (tv != null && tv.isAvailable) {
                openCamera(tv.width, tv.height)
            }
        } else {
            updateRepeatingPreview()
        }
    }

    private val surfaceListener = object : TextureView.SurfaceTextureListener {
        override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
            configureTransform(width, height)
            openCamera(width, height)
        }

        override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {
            configureTransform(width, height)
        }

        override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
            closeCamera()
            return true
        }

        override fun onSurfaceTextureUpdated(surface: SurfaceTexture) {
            if (pauseUiHistogram) return
            // Sample lightweight histogram every ~12 frames without stalling UI
            frameCounter++
            if (frameCounter % 12 == 0) {
                samplePreviewHistogramAsync()
            }
        }
    }

    private var frameCounter = 0

    @SuppressLint("MissingPermission")
    private fun openCamera(viewWidth: Int, viewHeight: Int) {
        val handler = cameraHandler ?: return
        val targetId = currentSettings.cameraId
        try {
            val chars = cameraManager.getCameraCharacteristics(targetId)
            activeCharacteristics = chars
            val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP) ?: return

            // Choose 4:3 or 16:9 preview size up to 1920x1440 for sharp OLED viewfinder
            val texSizes = map.getOutputSizes(SurfaceTexture::class.java) ?: arrayOf(Size(1280, 960))
            previewSize = texSizes
                .filter { it.width <= 1920 && it.height <= 1440 }
                .maxByOrNull { it.width.toLong() * it.height.toLong() }
                ?: texSizes.first()

            val maxJpeg = map.getOutputSizes(ImageFormat.JPEG)
                ?.maxByOrNull { it.width.toLong() * it.height.toLong() }
                ?: Size(4032, 3016)

            jpegReader?.close()
            jpegReader = ImageReader.newInstance(maxJpeg.width, maxJpeg.height, ImageFormat.JPEG, 4).apply {
                setOnImageAvailableListener({ reader ->
                    val img = reader.acquireNextImage() ?: return@setOnImageAvailableListener
                    saveJpegImage(img)
                }, handler)
            }

            val caps = chars.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES) ?: IntArray(0)
            val deviceSupportsRaw = caps.contains(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_RAW)
            rawReader?.close()
            rawReader = null
            if (deviceSupportsRaw && currentSettings.format.saveRaw) {
                val maxRaw = map.getOutputSizes(ImageFormat.RAW_SENSOR)
                    ?.maxByOrNull { it.width.toLong() * it.height.toLong() }
                if (maxRaw != null) {
                    rawReader = ImageReader.newInstance(maxRaw.width, maxRaw.height, ImageFormat.RAW_SENSOR, 3).apply {
                        setOnImageAvailableListener({ reader ->
                            val img = reader.acquireNextImage() ?: return@setOnImageAvailableListener
                            onRawImageReady(img)
                        }, handler)
                    }
                }
            }

            mainHandler.post { configureTransform(viewWidth, viewHeight) }
            cameraManager.openCamera(targetId, stateCallback, handler)
        } catch (e: Exception) {
            Log.e(TAG, "Failed opening camera $targetId", e)
            notifyStatus("Camera $targetId open failed: ${e.message}")
        }
    }

    private val stateCallback = object : CameraDevice.StateCallback() {
        override fun onOpened(camera: CameraDevice) {
            cameraDevice = camera
            createCaptureSession()
        }

        override fun onDisconnected(camera: CameraDevice) {
            camera.close()
            cameraDevice = null
        }

        override fun onError(camera: CameraDevice, error: Int) {
            camera.close()
            cameraDevice = null
            notifyStatus("Camera hardware error ($error)")
        }
    }

    @Volatile
    private var activeSessionHasPreview: Boolean = true
    @Volatile
    private var activeSessionHasJpeg: Boolean = false
    @Volatile
    private var activeSessionHasRaw: Boolean = false

    private fun createCaptureSession(attempt: Int = 0) {
        val device = cameraDevice ?: return
        val tv = textureView ?: return
        val st = tv.surfaceTexture ?: return
        st.setDefaultBufferSize(previewSize.width, previewSize.height)
        val previewSurface = Surface(st)

        val encSurf = tetherVideoSurface?.takeIf { it.isValid }
        val surfaces = mutableListOf<Surface>()
        var hasPreview = false
        var hasJpeg = false
        var hasRaw = false

        if (encSurf != null) {
            when (attempt) {
                0 -> {
                    // Attempt 0: preview + hardware video encoder + 1 still surface (RAW if offload, else JPEG)
                    surfaces.add(previewSurface); hasPreview = true
                    surfaces.add(encSurf)
                    if (tetherRawOffloadOnly && rawReader != null) {
                        surfaces.add(rawReader!!.surface); hasRaw = true
                    } else if (jpegReader != null) {
                        surfaces.add(jpegReader!!.surface); hasJpeg = true
                    }
                }
                1 -> {
                    // Attempt 1: CTS-guaranteed 2-surface preview + hardware video encoder
                    surfaces.add(previewSurface); hasPreview = true
                    surfaces.add(encSurf)
                }
                else -> {
                    // Attempt 2: pure sensor-head mode (hardware video encoder surface only — ideal for 4K + OLED blackout)
                    surfaces.add(encSurf)
                }
            }
        } else {
            surfaces.add(previewSurface); hasPreview = true
            jpegReader?.surface?.let { surfaces.add(it); hasJpeg = true }
            rawReader?.surface?.let { surfaces.add(it); hasRaw = true }
        }

        try {
            @Suppress("DEPRECATION")
            device.createCaptureSession(surfaces, object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(session: CameraCaptureSession) {
                    captureSession = session
                    activeSessionHasPreview = hasPreview
                    activeSessionHasJpeg = hasJpeg
                    activeSessionHasRaw = hasRaw
                    updateRepeatingPreview()
                    val capsFlag = buildList {
                        if (hasRaw) add("RAW16")
                        if (hasJpeg) add("JPEG")
                        if (encSurf != null) add("PV9S LIVE")
                        if (!hasPreview) add("HEADLESS")
                    }.joinToString("+")
                    notifyStatus("Cam ${currentSettings.cameraId} ready ($capsFlag | ${currentSettings.engineMode.label})")
                }

                override fun onConfigureFailed(session: CameraCaptureSession) {
                    if (encSurf != null && attempt < 2) {
                        Log.w(TAG, "CaptureSession attempt $attempt failed with PV9S surface; retrying fallback ${attempt + 1}")
                        notifyStatus("Camera2 stream limit on attempt $attempt; falling back to mode ${attempt + 1}...")
                        createCaptureSession(attempt + 1)
                    } else {
                        notifyStatus("Session configuration failed (attempt=$attempt)")
                    }
                }
            }, cameraHandler)
        } catch (e: Exception) {
            Log.e(TAG, "createCaptureSession error", e)
            notifyStatus("Session error: ${e.message}")
        }
    }

    private fun updateRepeatingPreview() {
        val device = cameraDevice ?: return
        val session = captureSession ?: return
        val st = textureView?.surfaceTexture
        val encSurf = tetherVideoSurface?.takeIf { it.isValid }

        try {
            val template = if (encSurf != null) {
                CameraDevice.TEMPLATE_RECORD
            } else {
                CameraDevice.TEMPLATE_PREVIEW
            }
            val builder = device.createCaptureRequest(template).apply {
                if (activeSessionHasPreview && st != null) {
                    addTarget(Surface(st))
                }
                if (encSurf != null) {
                    addTarget(encSurf)
                }
                applyManualAndVendorControls(this, isStillCapture = false)
            }
            session.setRepeatingRequest(builder.build(), null, cameraHandler)
        } catch (e: Exception) {
            Log.w(TAG, "Failed updating preview", e)
        }
    }

    fun isVideoStabilizationSupported(): Boolean {
        val modes = activeCharacteristics
            ?.get(CameraCharacteristics.CONTROL_AVAILABLE_VIDEO_STABILIZATION_MODES)
            ?: return false
        return modes.contains(CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_ON)
    }

    private fun applyManualAndVendorControls(
        builder: CaptureRequest.Builder,
        isStillCapture: Boolean
    ): LightVendorBridge.AppliedTagReport {
        val s = currentSettings

        // Manual vs Auto Exposure / ISO
        if (s.manualIso != null || s.manualExposureNs != null) {
            builder.set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_OFF)
            builder.set(CaptureRequest.SENSOR_SENSITIVITY, s.manualIso ?: 200)
            builder.set(CaptureRequest.SENSOR_EXPOSURE_TIME, s.manualExposureNs ?: 16_666_667L)
        } else {
            builder.set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
            builder.set(CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, s.exposureCompensationSteps)
        }

        // Manual vs Continuous Autofocus
        if (s.manualFocusDiopters != null) {
            builder.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_OFF)
            builder.set(CaptureRequest.LENS_FOCUS_DISTANCE, s.manualFocusDiopters)
        } else {
            val afMode = if (!isStillCapture && tetherVideoSurface != null) {
                CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO
            } else {
                CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE
            }
            builder.set(CaptureRequest.CONTROL_AF_MODE, afMode)
        }

        // On-phone Camera2 Electronic Video Stabilization (keep OFF for clean Gyroflow .gcsv!)
        val eisMode = if (!isStillCapture && s.videoStabilization && isVideoStabilizationSupported()) {
            CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_ON
        } else {
            CameraMetadata.CONTROL_VIDEO_STABILIZATION_MODE_OFF
        }
        builder.set(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE, eisMode)
        val oisModes = activeCharacteristics?.get(CameraCharacteristics.LENS_INFO_AVAILABLE_OPTICAL_STABILIZATION)
        if (oisModes != null && oisModes.contains(CameraMetadata.LENS_OPTICAL_STABILIZATION_MODE_OFF)) {
            builder.set(CaptureRequest.LENS_OPTICAL_STABILIZATION_MODE, CameraMetadata.LENS_OPTICAL_STABILIZATION_MODE_OFF)
        }

        builder.set(CaptureRequest.CONTROL_AWB_MODE, CaptureRequest.CONTROL_AWB_MODE_AUTO)

        // Hardware ISP Monochrome effect (gritty night-security B&W texture with raw sensor grain)
        val availEffects = activeCharacteristics?.get(CameraCharacteristics.CONTROL_AVAILABLE_EFFECTS)
        val monoSupported = availEffects != null && availEffects.contains(CameraMetadata.CONTROL_EFFECT_MODE_MONO)
        builder.set(
            CaptureRequest.CONTROL_EFFECT_MODE,
            if (s.monochromeMode && monoSupported) CameraMetadata.CONTROL_EFFECT_MODE_MONO
            else CameraMetadata.CONTROL_EFFECT_MODE_OFF
        )

        // Optional dual-LED continuous torch (close-range Blair Witch headlamp mode)
        val hasFlash = activeCharacteristics?.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
        if (hasFlash) {
            builder.set(
                CaptureRequest.FLASH_MODE,
                if (s.torchEnabled) CameraMetadata.FLASH_MODE_TORCH else CameraMetadata.FLASH_MODE_OFF
            )
        }

        if (isStillCapture) {
            builder.set(CaptureRequest.JPEG_QUALITY, 98.toByte())
            builder.set(CaptureRequest.JPEG_ORIENTATION, computeJpegOrientation())
            builder.set(
                CaptureRequest.NOISE_REDUCTION_MODE,
                if (s.monochromeMode) CameraMetadata.NOISE_REDUCTION_MODE_FAST
                else CameraMetadata.NOISE_REDUCTION_MODE_HIGH_QUALITY
            )
            builder.set(CaptureRequest.EDGE_MODE, CameraMetadata.EDGE_MODE_HIGH_QUALITY)
        } else if (s.monochromeMode) {
            // Preserve gritty raw low-light grain instead of smartphone oil-painting denoise
            builder.set(CaptureRequest.NOISE_REDUCTION_MODE, CameraMetadata.NOISE_REDUCTION_MODE_FAST)
        } else if (s.activePreset == "lowlight-close-stealth") {
            // Maximize clean shadow quality for no-torch close-range low-light video (24fps gives Spectra 280 full HQ temporal NR budget)
            builder.set(CaptureRequest.NOISE_REDUCTION_MODE, CameraMetadata.NOISE_REDUCTION_MODE_HIGH_QUALITY)
            builder.set(CaptureRequest.HOT_PIXEL_MODE, CameraMetadata.HOT_PIXEL_MODE_HIGH_QUALITY)
            builder.set(CaptureRequest.EDGE_MODE, CameraMetadata.EDGE_MODE_FAST)
            builder.set(
                CaptureRequest.COLOR_CORRECTION_ABERRATION_MODE,
                CameraMetadata.COLOR_CORRECTION_ABERRATION_MODE_HIGH_QUALITY
            )
        }

        // Inject Light Lux Capacitor ASIC vendor tags when in Direct 5-Cam mode
        return if (s.engineMode == EngineMode.LIGHT_5CAM_DIRECT) {
            vendorBridge.applyVendorPreset(s.cameraId, builder, s.lightPreset)
        } else {
            LightVendorBridge.AppliedTagReport("none", emptyList(), emptyList())
        }
    }

    /** Fires a still capture (or burst / intervalometer sequence depending on `CaptureSettings`). */
    fun triggerShutter(): Boolean {
        val s = currentSettings
        if (s.intervalSeconds > 0 && s.intervalTotalFrames > 1) {
            if (intervalActive.get()) {
                stopIntervalometer()
                return true
            } else {
                startIntervalometer(s.intervalSeconds, s.intervalTotalFrames)
                return true
            }
        }
        return captureStillNow()
    }

    fun captureStillNow(): Boolean {
        val device = cameraDevice ?: run {
            notifyStatus("Camera not ready")
            return false
        }
        val session = captureSession ?: return false
        val s = currentSettings

        return try {
            val stem = "PV9_${SimpleDateFormat("yyyyMMdd_HHmmss_SSS", Locale.US).format(Date())}"
            val builder = device.createCaptureRequest(CameraDevice.TEMPLATE_STILL_CAPTURE)

            var hasTarget = false
            if (s.format.saveJpeg && activeSessionHasJpeg && jpegReader != null) {
                builder.addTarget(jpegReader!!.surface)
                hasTarget = true
            }
            if (s.format.saveRaw && activeSessionHasRaw && rawReader != null) {
                synchronized(rawLock) {
                    latestRawImage?.close()
                    latestRawImage = null
                    latestCaptureResult = null
                    pendingRawStem = stem
                }
                builder.addTarget(rawReader!!.surface)
                hasTarget = true
            }
            if (!hasTarget && activeSessionHasJpeg && jpegReader != null) {
                builder.addTarget(jpegReader!!.surface)
                hasTarget = true
            }
            if (!hasTarget && activeSessionHasRaw && rawReader != null) {
                synchronized(rawLock) {
                    latestRawImage?.close()
                    latestRawImage = null
                    latestCaptureResult = null
                    pendingRawStem = stem
                }
                builder.addTarget(rawReader!!.surface)
                hasTarget = true
            }
            if (!hasTarget) {
                notifyStatus("Still capture unavailable while video-only fallback session is active")
                return false
            }

            val tagReport = applyManualAndVendorControls(builder, isStillCapture = true)
            val burst = if (s.engineMode == EngineMode.FAST_CAMERA2_PRO) s.burstCount.coerceIn(1, 5) else 1

            val callback = object : CameraCaptureSession.CaptureCallback() {
                override fun onCaptureCompleted(
                    session: CameraCaptureSession,
                    request: CaptureRequest,
                    result: TotalCaptureResult
                ) {
                    val vendorRes = vendorBridge.summarizeVendorResultKeys(result)
                    val summary = buildString {
                        if (tagReport.appliedKeys.isNotEmpty()) {
                            append("ReqTags:${tagReport.appliedKeys.size} ")
                        }
                        if (vendorRes.isNotEmpty()) {
                            append("HALTags:${vendorRes.size}")
                        }
                    }.trim()

                    if (s.format.saveRaw && rawReader != null) {
                        synchronized(rawLock) {
                            latestCaptureResult = result
                            tryFlushDngLocked(summary)
                        }
                    } else if (summary.isNotEmpty()) {
                        notifyStatus("Captured ($summary)")
                    }
                }

                override fun onCaptureFailed(
                    session: CameraCaptureSession,
                    request: CaptureRequest,
                    failure: CaptureFailure
                ) {
                    notifyStatus("Capture failed (reason=${failure.reason})")
                }
            }

            if (burst > 1) {
                val requests = List(burst) { builder.build() }
                session.captureBurst(requests, callback, cameraHandler)
                notifyStatus("Burst ${burst}x fired")
            } else {
                session.capture(builder.build(), callback, cameraHandler)
                val tagNote = if (tagReport.appliedKeys.isNotEmpty()) {
                    " [${tagReport.appliedKeys.size} ASIC tags]"
                } else ""
                notifyStatus("Shutter fired$tagNote")
            }
            true
        } catch (e: Exception) {
            Log.e(TAG, "captureStillNow failed", e)
            notifyStatus("Shutter error: ${e.message}")
            false
        }
    }

    private fun startIntervalometer(intervalSec: Int, totalFrames: Int) {
        intervalActive.set(true)
        intervalCaptured = 0
        notifyInterval(0, totalFrames, true)

        val runnable = object : Runnable {
            override fun run() {
                if (!intervalActive.get()) return
                captureStillNow()
                intervalCaptured++
                val done = intervalCaptured >= totalFrames
                notifyInterval(intervalCaptured, totalFrames, !done)
                if (done) {
                    intervalActive.set(false)
                    notifyStatus("Timelapse complete ($totalFrames frames)")
                } else {
                    mainHandler.postDelayed(this, intervalSec * 1000L)
                }
            }
        }
        intervalRunnable = runnable
        mainHandler.post(runnable)
    }

    fun stopIntervalometer() {
        if (intervalActive.getAndSet(false)) {
            intervalRunnable?.let { mainHandler.removeCallbacks(it) }
            intervalRunnable = null
            notifyInterval(intervalCaptured, currentSettings.intervalTotalFrames, false)
            notifyStatus("Timelapse stopped")
        }
    }

    private fun saveJpegImage(image: Image) {
        try {
            val buffer = image.planes[0].buffer
            val bytes = ByteArray(buffer.remaining())
            buffer.get(bytes)
            val stamp = SimpleDateFormat("yyyyMMdd_HHmmss_SSS", Locale.US).format(Date())
            val outFile = File(LightVendorBridge.getPureViewDcimDir(), "PV9_${stamp}.jpg")
            FileOutputStream(outFile).use { it.write(bytes) }
            indexMediaFile(outFile, "image/jpeg")
            mainHandler.post {
                listener?.onCaptureSaved(outFile, "image/jpeg", currentSettings.engineMode.label)
            }
        } catch (e: Exception) {
            Log.e(TAG, "Failed saving JPEG", e)
        } finally {
            image.close()
        }
    }

    private fun onRawImageReady(image: Image) {
        synchronized(rawLock) {
            latestRawImage?.close()
            latestRawImage = image
            tryFlushDngLocked("")
        }
    }

    private fun tryFlushDngLocked(vendorSummary: String) {
        val img = latestRawImage ?: return
        val res = latestCaptureResult ?: return
        val chars = activeCharacteristics ?: return
        val stem = pendingRawStem ?: "PV9_${System.currentTimeMillis()}"

        latestRawImage = null
        latestCaptureResult = null

        try {
            val sink = rawOffloadSink
            if (tetherRawOffloadOnly && sink != null) {
                val baos = ByteArrayOutputStream(16 * 1024 * 1024)
                DngCreator(chars, res).use { dng ->
                    dng.writeImage(baos, img)
                }
                val bytes = baos.toByteArray()
                val sensorTs = res.get(android.hardware.camera2.CaptureResult.SENSOR_TIMESTAMP)
                    ?: System.nanoTime()
                if (sink.invoke(bytes, sensorTs)) {
                    val mb = String.format("%.1fMB", bytes.size / (1024.0 * 1024.0))
                    notifyStatus("Streamed RAW16 DNG ($mb) -> Host (0B phone storage)")
                    return
                }
                // Fallback to local disk if no tethered client was connected
                val outFile = File(LightVendorBridge.getPureViewDcimDir(), "${stem}.dng")
                FileOutputStream(outFile).use { it.write(bytes) }
                indexMediaFile(outFile, "image/x-adobe-dng")
                mainHandler.post {
                    listener?.onCaptureSaved(
                        outFile,
                        "image/x-adobe-dng",
                        vendorSummary.ifEmpty { "RAW16 DNG" }
                    )
                }
                return
            }

            val outFile = File(LightVendorBridge.getPureViewDcimDir(), "${stem}.dng")
            DngCreator(chars, res).use { dng ->
                FileOutputStream(outFile).use { fos ->
                    dng.writeImage(fos, img)
                }
            }
            indexMediaFile(outFile, "image/x-adobe-dng")
            mainHandler.post {
                listener?.onCaptureSaved(
                    outFile,
                    "image/x-adobe-dng",
                    vendorSummary.ifEmpty { "RAW16 DNG" }
                )
            }
        } catch (e: Exception) {
            Log.e(TAG, "Failed writing DNG", e)
            notifyStatus("DNG write error: ${e.message}")
        } finally {
            img.close()
        }
    }

    /**
     * Thread-safe low-latency JPEG snapshot from the live viewfinder `TextureView`,
     * powering the Wi-Fi Remote Viewfinder web studio (`/api/preview.jpg`).
     */
    fun capturePreviewJpegBytes(maxWidth: Int = 720, quality: Int = 65): ByteArray? {
        val tv = textureView ?: return null
        if (!tv.isAvailable) return null

        var bitmap: Bitmap? = null
        val latch = CountDownLatch(1)
        mainHandler.post {
            try {
                val aspect = if (tv.width > 0) tv.height.toFloat() / tv.width.toFloat() else 0.75f
                val targetW = maxWidth.coerceAtLeast(240)
                val targetH = (targetW * aspect).toInt().coerceAtLeast(180)
                bitmap = tv.getBitmap(targetW, targetH)
            } catch (_: Throwable) {
            } finally {
                latch.countDown()
            }
        }
        latch.await(250, TimeUnit.MILLISECONDS)
        val bmp = bitmap ?: return null
        return try {
            val out = ByteArrayOutputStream(32 * 1024)
            bmp.compress(Bitmap.CompressFormat.JPEG, quality, out)
            out.toByteArray()
        } finally {
            bmp.recycle()
        }
    }

    private fun samplePreviewHistogramAsync() {
        val tv = textureView ?: return
        if (!tv.isAvailable) return
        val small = try {
            tv.getBitmap(96, 72)
        } catch (_: Throwable) {
            null
        } ?: return

        cameraHandler?.post {
            try {
                val bins = computeLuminanceHistogram64(small)
                mainHandler.post { listener?.onHistogramUpdated(bins) }
            } finally {
                small.recycle()
            }
        }
    }

    private fun configureTransform(viewWidth: Int, viewHeight: Int) {
        val tv = textureView ?: return
        if (viewWidth == 0 || viewHeight == 0) return
        val matrix = Matrix()
        val viewRect = RectF(0f, 0f, viewWidth.toFloat(), viewHeight.toFloat())
        val bufferRect = RectF(0f, 0f, previewSize.height.toFloat(), previewSize.width.toFloat())
        val centerX = viewRect.centerX()
        val centerY = viewRect.centerY()

        // Activity runs in landscape (rotation = 90 or 270)
        bufferRect.offset(centerX - bufferRect.centerX(), centerY - bufferRect.centerY())
        matrix.setRectToRect(viewRect, bufferRect, Matrix.ScaleToFit.FILL)
        val scale = maxOf(
            viewHeight.toFloat() / previewSize.height,
            viewWidth.toFloat() / previewSize.width
        )
        matrix.postScale(scale, scale, centerX, centerY)
        matrix.postRotate(270f, centerX, centerY)
        tv.setTransform(matrix)
    }

    private fun computeJpegOrientation(): Int {
        val chars = activeCharacteristics ?: return 0
        val sensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
        // Landscape primary orientation (Surface.ROTATION_90)
        return (sensorOrientation - 90 + 360) % 360
    }

    private fun indexMediaFile(file: File, mime: String) {
        try {
            MediaScannerConnection.scanFile(context, arrayOf(file.absolutePath), arrayOf(mime), null)
        } catch (_: Throwable) {}
    }

    private fun closeCamera() {
        try {
            captureSession?.close()
            captureSession = null
            cameraDevice?.close()
            cameraDevice = null
            jpegReader?.close()
            jpegReader = null
            synchronized(rawLock) {
                latestRawImage?.close()
                latestRawImage = null
                latestCaptureResult = null
            }
            rawReader?.close()
            rawReader = null
        } catch (e: Exception) {
            Log.w(TAG, "Error closing camera", e)
        }
    }

    private fun notifyStatus(msg: String) {
        mainHandler.post { listener?.onStatusMessage(msg) }
    }

    private fun notifyInterval(captured: Int, total: Int, active: Boolean) {
        mainHandler.post { listener?.onIntervalProgress(captured, total, active) }
    }

    companion object {
        private const val TAG = "FastCamera2Engine"

        fun computeLuminanceHistogram64(bitmap: Bitmap): IntArray {
            val bins = IntArray(64)
            val w = bitmap.width
            val h = bitmap.height
            val pixels = IntArray(w * h)
            bitmap.getPixels(pixels, 0, w, 0, 0, w, h)
            for (px in pixels) {
                val r = (px shr 16) and 0xFF
                val g = (px shr 8) and 0xFF
                val b = px and 0xFF
                // Rec. 709 integer luma approximation (0..255)
                val luma = ((r * 54 + g * 183 + b * 19) shr 8).coerceIn(0, 255)
                bins[luma shr 2]++
            }
            return bins
        }
    }
}
