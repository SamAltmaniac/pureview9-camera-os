package au.pureview.appliance.camera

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

data class CaptureSettings(
    val cameraId: String = "0",
    val engineMode: EngineMode = EngineMode.LIGHT_5CAM_DIRECT,
    val format: CaptureFormat = CaptureFormat.RAW_PLUS_JPEG,
    val lightPreset: LightVendorPreset = LightVendorPreset.FUSION_5CAM,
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
