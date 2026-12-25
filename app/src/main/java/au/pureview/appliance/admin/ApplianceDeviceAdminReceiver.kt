package au.pureview.appliance.admin

import android.app.admin.DeviceAdminReceiver
import android.app.admin.DevicePolicyManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.util.Log

/**
 * Enables optional Device Owner / LockTask Kiosk mode on locked-bootloader Android 10.
 * Whitelists our Camera Appliance, the stock 5-camera Light engine (`com.hmdglobal.camera2`),
 * and Android Settings (for Wi-Fi / Bluetooth pairing sheets) inside LockTask mode.
 */
class ApplianceDeviceAdminReceiver : DeviceAdminReceiver() {

    override fun onEnabled(context: Context, intent: Intent) {
        super.onEnabled(context, intent)
        configureLockTaskPackages(context)
    }

    companion object {
        private const val TAG = "PureViewAdmin"

        val ALLOWED_APPLIANCE_PACKAGES = arrayOf(
            "au.pureview.appliance",
            "com.hmdglobal.camera2",
            "com.hmdglobal.app.camera",
            "com.android.settings",
            "com.android.systemui"
        )

        fun getComponentName(context: Context): ComponentName =
            ComponentName(context.applicationContext, ApplianceDeviceAdminReceiver::class.java)

        fun configureLockTaskPackages(context: Context): Boolean {
            val dpm = context.getSystemService(Context.DEVICE_POLICY_SERVICE) as? DevicePolicyManager
                ?: return false
            val admin = getComponentName(context)
            return if (dpm.isDeviceOwnerApp(context.packageName)) {
                try {
                    dpm.setLockTaskPackages(admin, ALLOWED_APPLIANCE_PACKAGES)
                    Log.i(TAG, "Configured LockTask whitelist for PureView Camera Appliance")
                    true
                } catch (e: Exception) {
                    Log.w(TAG, "Failed configuring LockTask whitelist", e)
                    false
                }
            } else {
                false
            }
        }
    }
}
