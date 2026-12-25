package au.pureview.appliance.input

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.os.SystemClock
import android.view.KeyEvent

/**
 * Handles Bluetooth HID camera shutter remotes, selfie/tripod triggers, and physical volume keys.
 *
 * Includes a 320ms cross-keycode debounce window because inexpensive Bluetooth camera clickers
 * commonly emit `KEYCODE_VOLUME_UP` immediately followed by `KEYCODE_ENTER` on a single press.
 */
class BluetoothShutterController(
    private val debounceWindowMs: Long = 320L,
    private val clockMs: () -> Long = { SystemClock.elapsedRealtime() }
) {

    var enabled: Boolean = true
    private var lastTriggerAtMs: Long = -10_000L

    fun onKeyDown(keyCode: Int, event: KeyEvent?): Action {
        if (!enabled) return Action.IGNORED
        if (event != null && event.repeatCount > 0) {
            // Consume held shutter button repeats without firing runaway shots
            return if (isShutterKey(keyCode)) Action.CONSUMED_DEBOUNCED else Action.IGNORED
        }

        if (keyCode == KeyEvent.KEYCODE_FOCUS) {
            return Action.HALF_PRESS_FOCUS
        }

        if (!isShutterKey(keyCode)) {
            return Action.IGNORED
        }

        val now = clockMs()
        return if (now - lastTriggerAtMs < debounceWindowMs) {
            Action.CONSUMED_DEBOUNCED
        } else {
            lastTriggerAtMs = now
            Action.TRIGGER_SHUTTER
        }
    }

    fun isShutterKey(keyCode: Int): Boolean = when (keyCode) {
        KeyEvent.KEYCODE_CAMERA,
        KeyEvent.KEYCODE_VOLUME_UP,
        KeyEvent.KEYCODE_VOLUME_DOWN,
        KeyEvent.KEYCODE_ENTER,
        KeyEvent.KEYCODE_NUMPAD_ENTER,
        KeyEvent.KEYCODE_DPAD_CENTER,
        KeyEvent.KEYCODE_MEDIA_PLAY_PAUSE,
        KeyEvent.KEYCODE_HEADSETHOOK -> true
        else -> false
    }

    @SuppressLint("MissingPermission")
    fun describeBluetoothStatus(): String {
        val adapter = BluetoothAdapter.getDefaultAdapter()
            ?: return "Bluetooth: Hardware unavailable"
        if (!adapter.isEnabled) {
            return "Bluetooth: OFF"
        }
        return try {
            val bonded: Set<BluetoothDevice> = adapter.bondedDevices ?: emptySet()
            val names = bonded.mapNotNull { it.name?.takeIf { n -> n.isNotBlank() } }.take(3)
            val suffix = if (names.isNotEmpty()) " (${names.joinToString(", ")})" else ""
            "Bluetooth: ON | Paired: ${bonded.size}$suffix"
        } catch (_: SecurityException) {
            "Bluetooth: ON"
        }
    }

    enum class Action {
        IGNORED,
        HALF_PRESS_FOCUS,
        TRIGGER_SHUTTER,
        CONSUMED_DEBOUNCED
    }
}
