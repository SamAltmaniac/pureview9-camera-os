package au.pureview.appliance.sensor

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.hardware.TriggerEvent
import android.hardware.TriggerEventListener
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.ln
import kotlin.math.pow
import kotlin.math.sqrt

/**
 * Unified 3D-Scanner & Rig Sensor Hub for the Nokia 9 PureView (`AOP_sprout`).
 *
 * Wires every non-privileged (`perm: n/a`) hardware sensor discovered on `AOP_sprout`:
 *  - `icm4x6xx` 9-DOF Rotation Vector, Gravity, Linear Acceleration, Stationary/Motion Detect
 *  - `bosch_bmm150` Calibrated + Uncalibrated 3-Axis Magnetometer (Compass + 3D Hall-effect rig switch/filter detector)
 *  - `bosch_bmp285` Barometric Pressure (ISA altitude + zeroable relative height delta for 3D scanning)
 *  - `cm36686` Ambient Light (Lux + EV100) + Proximity (optional zero-shake wave-to-shoot trigger)
 *
 * Note: The high-rate 200 Hz raw gyroscope + accelerometer stream for Gyroflow remains dedicated
 * in [au.pureview.appliance.stream.ImuGyroStreamer]; this hub runs at UI/telemetry rates (~20 Hz)
 * for live pose stamping, 3D scanner metadata sidecars, and rig automation with negligible CPU cost.
 */
class RigSensorHub(context: Context) : SensorEventListener {

    interface RigEventListener {
        fun onMagneticTriggerFired(deltaUt: Float, slot: String) {}
        fun onWaveToShootFired() {}
        fun onStationaryStateChanged(isStationary: Boolean) {}
    }

    var listener: RigEventListener? = null

    private val sensorManager = context.getSystemService(Context.SENSOR_SERVICE) as SensorManager

    private val rotationSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_ROTATION_VECTOR)
    private val gravitySensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_GRAVITY)
    private val linearAccelSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_LINEAR_ACCELERATION)
    private val magCalSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_MAGNETIC_FIELD)
    private val magUncalSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_MAGNETIC_FIELD_UNCALIBRATED)
    private val pressureSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_PRESSURE)
    private val lightSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_LIGHT)
    private val proximitySensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_PROXIMITY)
    private val stationarySensor: Sensor? = if (Build.VERSION.SDK_INT >= 24) {
        sensorManager.getDefaultSensor(Sensor.TYPE_STATIONARY_DETECT)
    } else null
    private val motionSensor: Sensor? = if (Build.VERSION.SDK_INT >= 24) {
        sensorManager.getDefaultSensor(Sensor.TYPE_MOTION_DETECT)
    } else null

    @Volatile private var running = false

    // 9-DOF Attitude (Quaternion + Euler degrees)
    @Volatile var quatX = 0f; private set
    @Volatile var quatY = 0f; private set
    @Volatile var quatZ = 0f; private set
    @Volatile var quatW = 1f; private set
    @Volatile var headingDeg = 0f; private set
    @Volatile var pitchDeg = 0f; private set
    @Volatile var rollDeg = 0f; private set

    // Gravity & Linear Acceleration (m/s^2)
    @Volatile var gravX = 0f; private set
    @Volatile var gravY = 0f; private set
    @Volatile var gravZ = 9.81f; private set
    @Volatile var linAccX = 0f; private set
    @Volatile var linAccY = 0f; private set
    @Volatile var linAccZ = 0f; private set
    @Volatile var linearAccelMag = 0f; private set

    // Hardware + software stillness / tripod lock
    @Volatile var isStationary = false; private set
    private var lastMotionNs = 0L

    // Bosch BMM150 Magnetometer (Calibrated & Uncalibrated 3D Hall-Effect)
    @Volatile var magCalX = 0f; private set
    @Volatile var magCalY = 0f; private set
    @Volatile var magCalZ = 0f; private set
    @Volatile var magRawX = 0f; private set
    @Volatile var magRawY = 0f; private set
    @Volatile var magRawZ = 0f; private set
    @Volatile var magRawMagUt = 0f; private set
    @Volatile var magBaselineUt = 50f; private set
    @Volatile var magDeltaUt = 0f; private set
    @Volatile var magTriggerActive = false; private set
    @Volatile var magAccessorySlot = "NONE"; private set
    private var lastMagFireMs = 0L

    // Bosch BMP285 Barometer
    @Volatile var pressureHpa = 0f; private set
    @Volatile var altitudeM = 0f; private set
    @Volatile var baselineAltitudeM: Float? = null; private set
    @Volatile var deltaAltitudeM = 0f; private set

    // Vishay CM36686 Ambient Light & Proximity
    @Volatile var lux = 0f; private set
    @Volatile var ev100 = 0f; private set
    @Volatile var proximityCm = 5f; private set
    @Volatile var proximityMaxCm = 5f; private set
    @Volatile var isProximityNear = false; private set
    private var proxNearSinceMs = 0L
    private var lastWaveFireMs = 0L

    // Rig automation toggles (safe off by default until user arms them)
    @Volatile var waveToShootEnabled = false
    @Volatile var magneticTriggerEnabled = false
    @Volatile var magneticThresholdUt = 220f

    @Volatile var lastUpdateNs = 0L; private set

    private val rotMatrix = FloatArray(9)
    private val orientAngles = FloatArray(3)
    private val quatTmp = FloatArray(4)

    private val stationaryTrigger: TriggerEventListener = object : TriggerEventListener() {
        override fun onTrigger(event: TriggerEvent?) {
            if (!running) return
            updateStationary(true)
            motionSensor?.let { sensorManager.requestTriggerSensor(motionTrigger, it) }
        }
    }

    private val motionTrigger: TriggerEventListener = object : TriggerEventListener() {
        override fun onTrigger(event: TriggerEvent?) {
            if (!running) return
            updateStationary(false)
            stationarySensor?.let { sensorManager.requestTriggerSensor(stationaryTrigger, it) }
        }
    }

    fun start() {
        if (running) return
        running = true
        lastMotionNs = System.nanoTime()
        proximityMaxCm = proximitySensor?.maximumRange ?: 5f

        val uiUs = SensorManager.SENSOR_DELAY_UI // ~16-20 Hz, very low power
        val normUs = SensorManager.SENSOR_DELAY_NORMAL

        rotationSensor?.let { sensorManager.registerListener(this, it, uiUs) }
        gravitySensor?.let { sensorManager.registerListener(this, it, uiUs) }
        linearAccelSensor?.let { sensorManager.registerListener(this, it, uiUs) }
        magCalSensor?.let { sensorManager.registerListener(this, it, normUs) }
        magUncalSensor?.let { sensorManager.registerListener(this, it, uiUs) }
        pressureSensor?.let { sensorManager.registerListener(this, it, normUs) }
        lightSensor?.let { sensorManager.registerListener(this, it, normUs) }
        proximitySensor?.let { sensorManager.registerListener(this, it, uiUs) }

        stationarySensor?.let { sensorManager.requestTriggerSensor(stationaryTrigger, it) }
    }

    fun stop() {
        if (!running) return
        running = false
        sensorManager.unregisterListener(this)
        stationarySensor?.let { sensorManager.cancelTriggerSensor(stationaryTrigger, it) }
        motionSensor?.let { sensorManager.cancelTriggerSensor(motionTrigger, it) }
    }

    fun zeroRelativeAltitude() {
        if (pressureHpa > 100f) {
            baselineAltitudeM = altitudeM
            deltaAltitudeM = 0f
        } else {
            baselineAltitudeM = null
            deltaAltitudeM = 0f
        }
    }

    fun zeroMagneticBaseline() {
        if (magRawMagUt > 1f) {
            magBaselineUt = magRawMagUt
            magDeltaUt = 0f
        }
    }

    fun applyConfig(payload: JSONObject) {
        if (payload.has("waveToShootEnabled")) {
            waveToShootEnabled = payload.optBoolean("waveToShootEnabled", waveToShootEnabled)
        }
        if (payload.has("magneticTriggerEnabled")) {
            magneticTriggerEnabled = payload.optBoolean("magneticTriggerEnabled", magneticTriggerEnabled)
        }
        if (payload.has("magneticThresholdUt")) {
            magneticThresholdUt = payload.optDouble("magneticThresholdUt", magneticThresholdUt.toDouble())
                .toFloat().coerceIn(80f, 2000f)
        }
        if (payload.optBoolean("zeroAltitude", false)) {
            zeroRelativeAltitude()
        }
        if (payload.optBoolean("zeroMagneticBaseline", false)) {
            zeroMagneticBaseline()
        }
    }

    override fun onSensorChanged(event: SensorEvent) {
        if (!running) return
        val ts = event.timestamp
        lastUpdateNs = ts

        when (event.sensor.type) {
            Sensor.TYPE_ROTATION_VECTOR -> {
                SensorManager.getQuaternionFromVector(quatTmp, event.values)
                // Android returns [w, x, y, z]
                quatW = quatTmp[0]
                quatX = quatTmp[1]
                quatY = quatTmp[2]
                quatZ = quatTmp[3]
                SensorManager.getRotationMatrixFromVector(rotMatrix, event.values)
                SensorManager.getOrientation(rotMatrix, orientAngles)
                val azDeg = Math.toDegrees(orientAngles[0].toDouble()).toFloat()
                headingDeg = ((azDeg % 360f) + 360f) % 360f
                pitchDeg = Math.toDegrees(orientAngles[1].toDouble()).toFloat()
                rollDeg = Math.toDegrees(orientAngles[2].toDouble()).toFloat()
            }

            Sensor.TYPE_GRAVITY -> {
                gravX = event.values[0]
                gravY = event.values[1]
                gravZ = event.values[2]
            }

            Sensor.TYPE_LINEAR_ACCELERATION -> {
                linAccX = event.values[0]
                linAccY = event.values[1]
                linAccZ = event.values[2]
                val mag = SensorMath.vec3Mag(linAccX, linAccY, linAccZ)
                linearAccelMag = mag
                if (mag > 0.22f) {
                    lastMotionNs = ts
                    if (isStationary) updateStationary(false)
                } else if (!isStationary && ts - lastMotionNs > 1_500_000_000L) {
                    updateStationary(true)
                }
            }

            Sensor.TYPE_MAGNETIC_FIELD -> {
                magCalX = event.values[0]
                magCalY = event.values[1]
                magCalZ = event.values[2]
            }

            Sensor.TYPE_MAGNETIC_FIELD_UNCALIBRATED -> {
                val mx = event.values[0]
                val my = event.values[1]
                val mz = event.values[2]
                magRawX = mx
                magRawY = my
                magRawZ = mz
                val mag = SensorMath.vec3Mag(mx, my, mz)
                magRawMagUt = mag
                val delta = (mag - magBaselineUt).coerceAtLeast(0f)
                magDeltaUt = delta

                val slot = SensorMath.classifyMagneticSlot(mx, my, mz, delta, thresholdUt = 140f)
                magAccessorySlot = slot

                val trigHigh = magneticThresholdUt
                val trigLow = trigHigh * 0.72f
                val nowMs = System.currentTimeMillis()
                if (!magTriggerActive && delta >= trigHigh) {
                    magTriggerActive = true
                    if (magneticTriggerEnabled && nowMs - lastMagFireMs >= 800L) {
                        lastMagFireMs = nowMs
                        listener?.onMagneticTriggerFired(delta, slot)
                    }
                } else if (magTriggerActive && delta <= trigLow) {
                    magTriggerActive = false
                }
            }

            Sensor.TYPE_PRESSURE -> {
                val hpa = event.values[0]
                if (hpa > 100f) {
                    pressureHpa = hpa
                    val alt = SensorMath.pressureToAltitudeM(hpa)
                    altitudeM = alt
                    val base = baselineAltitudeM
                    if (base == null) {
                        baselineAltitudeM = alt
                        deltaAltitudeM = 0f
                    } else {
                        deltaAltitudeM = alt - base
                    }
                }
            }

            Sensor.TYPE_LIGHT -> {
                val lx = event.values[0].coerceAtLeast(0f)
                lux = lx
                ev100 = SensorMath.luxToEv100(lx)
            }

            Sensor.TYPE_PROXIMITY -> {
                val cm = event.values[0]
                proximityCm = cm
                val near = cm < (proximityMaxCm * 0.5f).coerceAtLeast(1f)
                val nowMs = System.currentTimeMillis()
                if (near && !isProximityNear) {
                    proxNearSinceMs = nowMs
                } else if (!near && isProximityNear) {
                    // Clean brief wave (60 ms .. 900 ms) avoids accidental pocket/table triggers
                    val heldMs = nowMs - proxNearSinceMs
                    if (waveToShootEnabled && heldMs in 60L..900L && nowMs - lastWaveFireMs >= 1200L) {
                        lastWaveFireMs = nowMs
                        listener?.onWaveToShootFired()
                    }
                }
                isProximityNear = near
            }
        }
    }

    override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit

    private fun updateStationary(still: Boolean) {
        if (isStationary != still) {
            isStationary = still
            listener?.onStationaryStateChanged(still)
        }
    }

    /** Full live JSON snapshot for `/api/sensors`, `/api/status`, and 3D-scanner `.pose.json` sidecars. */
    fun toJson(): JSONObject = JSONObject().apply {
        put("timestampNs", lastUpdateNs)
        put("epochMs", System.currentTimeMillis())

        // 9-DOF Pose (Quaternion [w,x,y,z] + Euler degrees)
        put("quaternionWxyz", JSONArray().apply {
            put(round4(quatW)); put(round4(quatX)); put(round4(quatY)); put(round4(quatZ))
        })
        put("headingDeg", round2(headingDeg))
        put("pitchDeg", round2(pitchDeg))
        put("rollDeg", round2(rollDeg))

        // Gravity & Linear Acceleration
        put("gravityMps2", JSONArray().apply {
            put(round3(gravX)); put(round3(gravY)); put(round3(gravZ))
        })
        put("linearAccelMps2", JSONArray().apply {
            put(round3(linAccX)); put(round3(linAccY)); put(round3(linAccZ))
        })
        put("linearAccelMag", round3(linearAccelMag))
        put("isStationary", isStationary)

        // Barometer (BMP285)
        put("pressureHpa", round2(pressureHpa))
        put("altitudeM", round2(altitudeM))
        put("deltaAltitudeM", round2(deltaAltitudeM))

        // Light & Proximity (CM36686)
        put("lux", round1(lux))
        put("ev100", round2(ev100))
        put("proximityCm", round1(proximityCm))
        put("isProximityNear", isProximityNear)

        // 3-Axis Magnetometer / 3D Hall-Effect (BMM150)
        put("magCalUt", JSONArray().apply {
            put(round2(magCalX)); put(round2(magCalY)); put(round2(magCalZ))
        })
        put("magRawUt", JSONArray().apply {
            put(round2(magRawX)); put(round2(magRawY)); put(round2(magRawZ))
        })
        put("magRawMagUt", round1(magRawMagUt))
        put("magDeltaUt", round1(magDeltaUt))
        put("magTriggerActive", magTriggerActive)
        put("magAccessorySlot", magAccessorySlot)

        // Rig trigger config & hardware presence
        put("waveToShootEnabled", waveToShootEnabled)
        put("magneticTriggerEnabled", magneticTriggerEnabled)
        put("magneticThresholdUt", round1(magneticThresholdUt))
        put("availableSensors", JSONObject().apply {
            put("rotationVector", rotationSensor != null)
            put("gravity", gravitySensor != null)
            put("linearAcceleration", linearAccelSensor != null)
            put("magnetometer", magCalSensor != null)
            put("magnetometerUncalibrated", magUncalSensor != null)
            put("barometer", pressureSensor != null)
            put("ambientLight", lightSensor != null)
            put("proximity", proximitySensor != null)
            put("stationaryDetect", stationarySensor != null)
        })
    }

    private fun round1(v: Float): Double = Math.round(v * 10.0) / 10.0
    private fun round2(v: Float): Double = Math.round(v * 100.0) / 100.0
    private fun round3(v: Float): Double = Math.round(v * 1000.0) / 1000.0
    private fun round4(v: Float): Double = Math.round(v * 10000.0) / 10000.0
}

/** Pure-JVM sensor math utilities (unit-tested independently of Android framework). */
object SensorMath {
    fun vec3Mag(x: Float, y: Float, z: Float): Float = sqrt(x * x + y * y + z * z)

    /** Standard ISA barometric altitude in meters from pressure in hPa (sea level = 1013.25 hPa). */
    fun pressureToAltitudeM(pressureHpa: Float, seaLevelHpa: Float = 1013.25f): Float {
        if (pressureHpa <= 0f || seaLevelHpa <= 0f) return 0f
        return (44330.0 * (1.0 - (pressureHpa.toDouble() / seaLevelHpa.toDouble()).pow(0.19029495718363465))).toFloat()
    }

    /** Computes standard photographic EV100 from incident illuminance in Lux: EV100 = log2(Lux / 2.5). */
    fun luxToEv100(lux: Float): Float {
        if (lux <= 0.01f) return -8f
        return (ln(lux.toDouble() / 2.5) / ln(2.0)).toFloat()
    }

    /**
     * Classifies a strong local magnetic anomaly (from a neodymium magnet embedded in a 3D-printed
     * clip-on filter ring, lens cap, or handle switch) into 6 directional slots by dominant axis.
     */
    fun classifyMagneticSlot(
        mx: Float,
        my: Float,
        mz: Float,
        deltaUt: Float,
        thresholdUt: Float = 140f
    ): String {
        if (deltaUt < thresholdUt) return "NONE"
        val ax = abs(mx)
        val ay = abs(my)
        val az = abs(mz)
        return when {
            ax >= ay && ax >= az -> if (mx >= 0f) "POS_X" else "NEG_X"
            ay >= ax && ay >= az -> if (my >= 0f) "POS_Y" else "NEG_Y"
            else -> if (mz >= 0f) "POS_Z" else "NEG_Z"
        }
    }
}
