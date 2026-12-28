package app.beamdrop

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Helper to launch and detect an offline Android hotspot (no internet/cellular data needed)
 * so a Windows PC can connect directly to the phone's Wi-Fi network.
 */
class HotspotHelper(private val context: Context) {
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private var localInfo: HotspotInfo? = null

    data class HotspotInfo(
        val ssid: String,
        val passphrase: String,
    )

    fun currentLocalHotspotInfo(): HotspotInfo? = localInfo

    fun isLocalHotspotActive(): Boolean = reservation != null

    /**
     * Detects whether Android's system Mobile Hotspot (Wi-Fi AP tethering) is currently ON,
     * checking both WifiManager.isWifiApEnabled (reflection fallback) and active hotspot AP interfaces.
     */
    fun isSystemHotspotActive(): Boolean {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        try {
            val method = wifi.javaClass.getDeclaredMethod("isWifiApEnabled")
            method.isAccessible = true
            val enabled = method.invoke(wifi) as? Boolean
            if (enabled == true) return true
        } catch (_: Exception) {
            // Hidden API blocked on newer Android versions; fall back to interface inspection below.
        }

        return try {
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return false
            for (iface in ifaces) {
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.lowercase()
                val looksLikeAp = name.startsWith("ap")
                    || name.startsWith("swlan")
                    || name.startsWith("softap")
                    || name == "wlan1"
                    || name == "wlan2"
                    || name.startsWith("rndis")
                if (looksLikeAp) {
                    val hasV4 = iface.inetAddresses.toList().any { it is Inet4Address && !it.isLoopbackAddress }
                    if (hasV4) return true
                }
                for (addr in iface.inetAddresses) {
                    if (addr is Inet4Address && !addr.isLoopbackAddress) {
                        val ip = addr.hostAddress ?: continue
                        if (ip.startsWith("192.168.43.") || ip.startsWith("192.168.42.") || ip.endsWith(".1") && ip.startsWith("192.168.")) {
                            return true
                        }
                    }
                }
            }
            false
        } catch (_: Exception) {
            false
        }
    }

    fun isAnyHotspotActive(): Boolean = isLocalHotspotActive() || isSystemHotspotActive()

    @SuppressLint("MissingPermission")
    fun startOfflineHotspot(
        onStarted: (HotspotInfo) -> Unit,
        onStopped: () -> Unit,
        onError: (String) -> Unit,
    ) {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        if (reservation != null) {
            localInfo?.let(onStarted)
            return
        }
        try {
            wifi.startLocalOnlyHotspot(
                object : WifiManager.LocalOnlyHotspotCallback() {
                    override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                        reservation = res
                        val info = extractInfo(res)
                        localInfo = info
                        if (info != null) {
                            onStarted(info)
                        } else {
                            onError("Hotspot started, check Android Wi-Fi settings for SSID.")
                        }
                    }

                    override fun onStopped() {
                        reservation = null
                        localInfo = null
                        onStopped()
                    }

                    override fun onFailed(reason: Int) {
                        reservation = null
                        localInfo = null
                        onError("Could not start Local-Only Hotspot (code $reason). You can turn on Mobile Hotspot in Settings instead.")
                    }
                },
                Handler(Looper.getMainLooper()),
            )
        } catch (e: SecurityException) {
            onError("Grant Nearby Devices / Location permission, or use Mobile Hotspot in Settings.")
        } catch (e: Exception) {
            onError(e.message ?: "Failed to start offline hotspot.")
        }
    }

    fun stopOfflineHotspot() {
        reservation?.close()
        reservation = null
        localInfo = null
    }

    fun openHotspotSettings() {
        val intent = Intent(Settings.ACTION_WIRELESS_SETTINGS).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(intent)
    }

    @Suppress("DEPRECATION")
    private fun extractInfo(res: WifiManager.LocalOnlyHotspotReservation): HotspotInfo? {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val cfg = res.softApConfiguration
            HotspotInfo(
                ssid = cfg.ssid ?: "BeamDrop-AP",
                passphrase = cfg.passphrase ?: "",
            )
        } else {
            val cfg = res.wifiConfiguration ?: return null
            HotspotInfo(
                ssid = cfg.SSID ?: "BeamDrop-AP",
                passphrase = cfg.preSharedKey ?: "",
            )
        }
    }
}
