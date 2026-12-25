package au.pureview.appliance.network

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Binder
import android.os.IBinder
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Foreground Wireless Tethering Service keeping the Nokia 9 PureView's 802.11ac 5 GHz Wi-Fi
 * in `WIFI_MODE_FULL_HIGH_PERF` while serving RAW DNGs or operating the remote viewfinder,
 * even when switching briefly to `com.hmdglobal.camera2` in Hybrid 5-Cam mode.
 */
class ApplianceNetworkService : Service() {

    inner class LocalBinder : Binder() {
        fun getService(): ApplianceNetworkService = this@ApplianceNetworkService
    }

    private val binder = LocalBinder()
    private var wifiLock: WifiManager.WifiLock? = null

    override fun onCreate() {
        super.onCreate()
        startForegroundWithChannel()
        acquireHighPerfWifiLock()
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        return START_STICKY
    }

    override fun onDestroy() {
        releaseWifiLock()
        super.onDestroy()
    }

    private fun startForegroundWithChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val channel = NotificationChannel(
            CHANNEL_ID,
            "PureView Wireless Tether",
            NotificationManager.IMPORTANCE_LOW
        )
        nm.createNotificationChannel(channel)

        val ip = detectWifiIpv4(this) ?: "offline"
        val notification = Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("PureView 9 Wireless Camera Studio")
            .setContentText("Wi-Fi Studio active at http://$ip:8080")
            .setSmallIcon(android.R.drawable.ic_menu_camera)
            .setOngoing(true)
            .build()

        startForeground(NOTIFICATION_ID, notification)
    }

    private fun acquireHighPerfWifiLock() {
        val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
        @Suppress("DEPRECATION")
        wifiLock = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "PureView9:WifiStudioLock").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    private fun releaseWifiLock() {
        try {
            if (wifiLock?.isHeld == true) wifiLock?.release()
        } catch (_: Throwable) {}
        wifiLock = null
    }

    companion object {
        private const val CHANNEL_ID = "pureview_wifi_studio"
        private const val NOTIFICATION_ID = 9001

        fun detectWifiIpv4(context: Context): String? {
            try {
                val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                @Suppress("DEPRECATION")
                val ipInt = wm?.connectionInfo?.ipAddress ?: 0
                if (ipInt != 0) {
                    return String.format(
                        "%d.%d.%d.%d",
                        ipInt and 0xff,
                        (ipInt shr 8) and 0xff,
                        (ipInt shr 16) and 0xff,
                        (ipInt shr 24) and 0xff
                    )
                }
            } catch (_: Throwable) {}

            return try {
                NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                    .filter { it.isUp && !it.isLoopback }
                    .flatMap { it.inetAddresses.toList() }
                    .filterIsInstance<Inet4Address>()
                    .firstOrNull { !it.isLoopbackAddress }
                    ?.hostAddress
            } catch (_: Throwable) {
                null
            }
        }
    }
}
