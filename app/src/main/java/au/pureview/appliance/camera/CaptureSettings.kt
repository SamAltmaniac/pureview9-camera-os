package au.pureview.appliance.camera

import org.json.JSONArray
import org.json.JSONObject

enum class EngineMode(val label: String) {
    /** Camera2 pipeline injecting discovered Light Lux Capacitor / Qualcomm vendor tags */
    LIGHT_5CAM_DIRECT("5-CAM ASIC (Direct)"),

    /** Zero-lag single-sensor Camera2 Pro mode with instant RAW DNG + JPEG, burst & timelapse */
    FAST_CAMERA2_PRO("FAST PRO (Zero-Lag)"),

    /** Launches stock HMD/Light 5-cam engine & auto-ingests/offloads background DNGs */
    HYBRID_STOCK_5CAM("HYBRID 5-CAM (Hot-Folder)")
}

enum class CaptureFormat(val label: String, val saveRaw: Boolean, val saveJpeg: Boolean) {
    RAW_PLUS_JPEG("DNG + JPG", saveRaw = true, saveJpeg = true),
    RAW_DNG_ONLY("RAW DNG", saveRaw = true, saveJpeg = false),
    JPEG_ONLY("JPEG", saveRaw = false, saveJpeg = true)
}

enum class LightVendorPreset(val id: String, val label: String) {
    NONE("none", "Standard HAL"),
    FUSION_5CAM("light_5cam_fusion", "5-Cam HDR Fusion"),
    MONO_3CAM("light_3cam_mono", "3-Cam Monochrome"),
    DEPTH_1200("light_depth_1200", "1200-Layer Depth")
}

/**
 * Unified multi-axis Studio & Field Recording Profiles that configure transport,
 * engine mode, Light ASIC preset, capture format, EIS, RAW offload, and OLED blackout atomically.
 */
enum class RecordingProfile(
    val id: String,
    val label: String,
    val summary: String,
    val transportProfileId: String,
    val engineMode: EngineMode,
    val lightPreset: LightVendorPreset,
    val format: CaptureFormat,
    val videoStabilization: Boolean,
    val rawOffloadOnly: Boolean,
    val oledBlackout: Boolean,
    val recommendedStab: String,
    val monochromeMode: Boolean = false,
    val torchEnabled: Boolean = false,
    val manualIso: Int? = null,
    val manualExposureNs: Long? = null,
    val manualFocusDiopters: Float? = null,
    val videoWidthOverride: Int? = null,
    val videoHeightOverride: Int? = null,
    val videoFpsOverride: Int? = null,
    val videoBitrateMbpsOverride: Int? = null
) {
    CINEMA_4K_GYRO(
        id = "cinema-4k-gyro",
        label = "4K30 Cinema (Gyroflow)",
        summary = "USB-C 4K30 100M HEVC, EIS OFF for clean 200Hz Gyroflow .gcsv + RAM RAW16 + OLED Blackout",
        transportProfileId = "usb-studio",
        engineMode = EngineMode.FAST_CAMERA2_PRO,
        lightPreset = LightVendorPreset.NONE,
        format = CaptureFormat.RAW_DNG_ONLY,
        videoStabilization = false,
        rawOffloadOnly = true,
        oledBlackout = true,
        recommendedStab = "gyroflow"
    ),
    WEBCAM_1080P60_EIS(
        id = "webcam-1080p60-eis",
        label = "1080p60 Live Webcam (EIS)",
        summary = "USB-C 1080p60 80M HEVC, in-camera EIS ON, OLED Blackout ON — ready for v4l2loopback / OBS",
        transportProfileId = "usb-1080p60",
        engineMode = EngineMode.FAST_CAMERA2_PRO,
        lightPreset = LightVendorPreset.NONE,
        format = CaptureFormat.JPEG_ONLY,
        videoStabilization = true,
        rawOffloadOnly = false,
        oledBlackout = true,
        recommendedStab = "camera2-eis"
    ),
    HANDHELD_WIFI_EIS(
        id = "handheld-wifi-eis",
        label = "5GHz Handheld Video (EIS)",
        summary = "Wi-Fi 5G 1080p30 28M adaptive, in-camera EIS ON, viewfinder awake for untethered handheld use",
        transportProfileId = "wifi-5g",
        engineMode = EngineMode.FAST_CAMERA2_PRO,
        lightPreset = LightVendorPreset.NONE,
        format = CaptureFormat.RAW_PLUS_JPEG,
        videoStabilization = true,
        rawOffloadOnly = false,
        oledBlackout = false,
        recommendedStab = "camera2-eis"
    ),
    SCANNER_5CAM_3D(
        id = "scanner-5cam-3d",
        label = "5-Cam 3D Scanner Station",
        summary = "USB-C tethered 5-cam LRI + 9-DOF/Baro/Hall .pose.json sidecars, EIS OFF, Depth-1200 preset",
        transportProfileId = "usb-studio",
        engineMode = EngineMode.LIGHT_5CAM_DIRECT,
        lightPreset = LightVendorPreset.DEPTH_1200,
        format = CaptureFormat.RAW_DNG_ONLY,
        videoStabilization = false,
        rawOffloadOnly = true,
        oledBlackout = false,
        recommendedStab = "tripod-lock"
    ),
    MONOCHROME_RAW_STUDIO(
        id = "monochrome-raw-studio",
        label = "Fine-Art 3x Mono / L-RGB",
        summary = "USB-C tethered 5-cam LRI & RAW16 offload, EIS OFF, 3-Cam Monochrome ASIC preset",
        transportProfileId = "usb-studio",
        engineMode = EngineMode.LIGHT_5CAM_DIRECT,
        lightPreset = LightVendorPreset.MONO_3CAM,
        format = CaptureFormat.RAW_DNG_ONLY,
        videoStabilization = false,
        rawOffloadOnly = true,
        oledBlackout = false,
        recommendedStab = "none"
    ),
    LOWLIGHT_LONGRANGE(
        id = "lowlight-longrange",
        label = "Low-Light / Safe RF",
        summary = "Wi-Fi Safe 720p30 10->4M adaptive, EIS OFF to prevent dark-frame smear, manual shutter friendly",
        transportProfileId = "wifi-safe",
        engineMode = EngineMode.FAST_CAMERA2_PRO,
        lightPreset = LightVendorPreset.NONE,
        format = CaptureFormat.RAW_PLUS_JPEG,
        videoStabilization = false,
        rawOffloadOnly = false,
        oledBlackout = false,
        recommendedStab = "gyroflow"
    ),
    SECURITY_NIGHT_CLOSE(
        id = "security-night-close",
        label = "Night Security / Blair Witch (Close)",
        summary = "1080p24 gritty B&W ISP mono, ISO 3200, 1/24s shutter, close focus lock (0.8m), EIS OFF, OLED stealth blackout, optional torch",
        transportProfileId = "usb-studio",
        engineMode = EngineMode.FAST_CAMERA2_PRO,
        lightPreset = LightVendorPreset.MONO_3CAM,
        format = CaptureFormat.RAW_PLUS_JPEG,
        videoStabilization = false,
        rawOffloadOnly = true,
        oledBlackout = true,
        recommendedStab = "none",
        monochromeMode = true,
        torchEnabled = false,
        manualIso = 3200,
        manualExposureNs = 41_666_667L,
        manualFocusDiopters = 1.25f,
        videoWidthOverride = 1920,
        videoHeightOverride = 1080,
        videoFpsOverride = 24,
        videoBitrateMbpsOverride = 18
    ),
    LOWLIGHT_CLOSE_STEALTH(
        id = "lowlight-close-stealth",
        label = "Low-Light Close Stealth (HQ)",
        summary = "1080p24 35M HEVC color, torch OFF, 0-nit pure-black OLED (no hint text), auto-exposure (up to 1/24s), 0.7m close focus lock, HQ temporal NR + hot-pixel suppression, EIS OFF (long-runtime stealth)",
        transportProfileId = "usb-studio",
        engineMode = EngineMode.FAST_CAMERA2_PRO,
        lightPreset = LightVendorPreset.NONE,
        format = CaptureFormat.RAW_PLUS_JPEG,
        videoStabilization = false,
        rawOffloadOnly = true,
        oledBlackout = true,
        recommendedStab = "gyroflow",
        monochromeMode = false,
        torchEnabled = false,
        manualIso = null,
        manualExposureNs = null,
        manualFocusDiopters = 1.43f,
        videoWidthOverride = 1920,
        videoHeightOverride = 1080,
        videoFpsOverride = 24,
        videoBitrateMbpsOverride = 35
    );

    fun toJson(): JSONObject = JSONObject().apply {
        put("id", id)
        put("label", label)
        put("summary", summary)
        put("transportProfile", transportProfileId)
        put("engineMode", engineMode.name)
        put("lightPreset", lightPreset.name)
        put("format", format.name)
        put("videoStabilization", videoStabilization)
        put("monochromeMode", monochromeMode)
        put("torchEnabled", torchEnabled)
        put("manualIso", manualIso ?: JSONObject.NULL)
        put("manualExposureNs", manualExposureNs ?: JSONObject.NULL)
        put("manualFocusDiopters", manualFocusDiopters ?: JSONObject.NULL)
        put("videoWidth", videoWidthOverride ?: JSONObject.NULL)
        put("videoHeight", videoHeightOverride ?: JSONObject.NULL)
        put("videoFps", videoFpsOverride ?: JSONObject.NULL)
        put("videoBitrateMbps", videoBitrateMbpsOverride ?: JSONObject.NULL)
        put("rawOffloadOnly", rawOffloadOnly)
        put("oledBlackout", oledBlackout)
        put("recommendedStab", recommendedStab)
    }

    companion object {
        fun fromId(raw: String?): RecordingProfile? {
            if (raw.isNullOrBlank()) return null
            val norm = raw.trim().lowercase().replace('_', '-')
            return values().firstOrNull { it.id == norm || it.name.lowercase().replace('_', '-') == norm }
        }

        fun allToJsonArray(): JSONArray = JSONArray().apply {
            values().forEach { put(it.toJson()) }
        }
    }
}

data class CaptureSettings(
    val cameraId: String = "0",
    val engineMode: EngineMode = EngineMode.LIGHT_5CAM_DIRECT,
    val format: CaptureFormat = CaptureFormat.RAW_PLUS_JPEG,
    val lightPreset: LightVendorPreset = LightVendorPreset.FUSION_5CAM,
    /** On-phone Camera2 electronic video stabilization (keep false for clean Gyroflow .gcsv!) */
    val videoStabilization: Boolean = false,
    /** Hardware ISP B&W effect (CONTROL_EFFECT_MODE_MONO) + low noise reduction for gritty night-cam texture */
    val monochromeMode: Boolean = false,
    /** Dual-LED flash continuous torch mode for close-range dark-room / Blair Witch illumination */
    val torchEnabled: Boolean = false,
    /** Currently applied multi-axis RecordingProfile id, or null when customized manually */
    val activePreset: String? = null,
    /** null = Auto ISO; otherwise explicit ISO (e.g., 100, 200, 400, 800, 1600, 3200) */
    val manualIso: Int? = null,
    /** null = Auto Exposure; otherwise exposure duration in nanoseconds */
    val manualExposureNs: Long? = null,
    /** null = Continuous AF; otherwise focus distance in diopters (0.0f = infinity) */
    val manualFocusDiopters: Float? = null,
    /** EV compensation steps (used when manualIso / manualExposureNs are null) */
    val exposureCompensationSteps: Int = 0,
    /** Number of frames per shutter press in Fast Pro mode (1, 3, or 5) */
    val burstCount: Int = 1,
    /** Intervalometer settings (0 = disabled) */
    val intervalSeconds: Int = 0,
    val intervalTotalFrames: Int = 0
) {
    fun toJson(): JSONObject = JSONObject().apply {
        put("cameraId", cameraId)
        put("engineMode", engineMode.name)
        put("engineLabel", engineMode.label)
        put("format", format.name)
        put("formatLabel", format.label)
        put("lightPreset", lightPreset.name)
        put("lightPresetLabel", lightPreset.label)
        put("videoStabilization", videoStabilization)
        put("monochromeMode", monochromeMode)
        put("torchEnabled", torchEnabled)
        put("activePreset", activePreset ?: JSONObject.NULL)
        put("manualIso", manualIso ?: JSONObject.NULL)
        put("manualExposureNs", manualExposureNs ?: JSONObject.NULL)
        put("manualFocusDiopters", manualFocusDiopters ?: JSONObject.NULL)
        put("exposureCompensationSteps", exposureCompensationSteps)
        put("burstCount", burstCount)
        put("intervalSeconds", intervalSeconds)
        put("intervalTotalFrames", intervalTotalFrames)
    }

    companion object {
        val ISO_CHOICES: List<Int?> = listOf(null, 100, 200, 400, 800, 1600, 3200)

        /** Common shutter speeds in nanoseconds (null = AUTO) */
        val SHUTTER_CHOICES_NS: List<Pair<String, Long?>> = listOf(
            "AUTO" to null,
            "1/4000" to 250_000L,
            "1/1000" to 1_000_000L,
            "1/250" to 4_000_000L,
            "1/60" to 16_666_667L,
            "1/15" to 66_666_667L,
            "1/4s" to 250_000_000L,
            "1s" to 1_000_000_000L,
            "2s" to 2_000_000_000L
        )

        fun formatShutter(ns: Long?): String {
            if (ns == null || ns <= 0L) return "AUTO"
            return if (ns >= 900_000_000L) {
                String.format("%.1fs", ns / 1_000_000_000.0)
            } else {
                val denom = (1_000_000_000.0 / ns).toInt().coerceAtLeast(1)
                "1/$denom"
            }
        }
    }
}
