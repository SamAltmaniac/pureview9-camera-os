package au.pureview.appliance.stream

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Streams high-rate IMU gyroscope + accelerometer samples over [TetherStreamServer]
 * for Gyroflow stabilization on the tethered NixOS machine (essential since the Nokia 9
 * PureView lenses intentionally omit OIS to preserve 5-camera stereo calibration).
 */
class ImuGyroStreamer(
    context: Context,
    private val streamServer: TetherStreamServer
) : SensorEventListener {

    private val sensorManager = context.getSystemService(Context.SENSOR_SERVICE) as SensorManager
    private val gyroSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_GYROSCOPE)
    private val accelSensor: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)

    private val running = AtomicBoolean(false)
    private val lock = Any()
    private val batch = StringBuilder(4096)
    private var lastFlushNs = 0L

    @Volatile
    private var lastAx = 0f
    @Volatile
    private var lastAy = 0f
    @Volatile
    private var lastAz = 0f

    fun start() {
        if (running.getAndSet(true)) return
        lastFlushNs = System.nanoTime()
        // ~200 Hz (5000 us) is ideal for Gyroflow without saturating CPU
        gyroSensor?.let {
            sensorManager.registerListener(this, it, 5_000)
        }
        accelSensor?.let {
            sensorManager.registerListener(this, it, 5_000)
        }
    }

    fun stop() {
        if (!running.getAndSet(false)) return
        sensorManager.unregisterListener(this)
        flushBatch(System.nanoTime())
    }

    override fun onSensorChanged(event: SensorEvent) {
        if (!running.get()) return
        when (event.sensor.type) {
            Sensor.TYPE_ACCELEROMETER -> {
                lastAx = event.values[0]
                lastAy = event.values[1]
                lastAz = event.values[2]
            }
            Sensor.TYPE_GYROSCOPE -> {
                val ts = event.timestamp
                val gx = event.values[0]
                val gy = event.values[1]
                val gz = event.values[2]
                var toSend: ByteArray? = null
                synchronized(lock) {
                    batch.append(ts).append(',')
                        .append(gx).append(',')
                        .append(gy).append(',')
                        .append(gz).append(',')
                        .append(lastAx).append(',')
                        .append(lastAy).append(',')
                        .append(lastAz).append('\n')
                    if (ts - lastFlushNs >= 100_000_000L || batch.length >= 3072) {
                        toSend = batch.toString().toByteArray(Charsets.UTF_8)
                        batch.setLength(0)
                        lastFlushNs = ts
                    }
                }
                toSend?.let { streamServer.publishGyroBatch(it, ts) }
            }
        }
    }

    override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit

    private fun flushBatch(ts: Long) {
        val toSend = synchronized(lock) {
            if (batch.isEmpty()) null else {
                val b = batch.toString().toByteArray(Charsets.UTF_8)
                batch.setLength(0)
                b
            }
        }
        toSend?.let { streamServer.publishGyroBatch(it, ts) }
    }
}
