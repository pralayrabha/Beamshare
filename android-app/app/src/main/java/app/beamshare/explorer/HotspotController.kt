package app.beamshare.explorer

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.core.content.ContextCompat
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Manages Android LocalOnlyHotspot (API 26+) and dynamic local Wi-Fi / hotspot IPv4 discovery.
 * Never assumes a hardcoded hotspot IP address.
 */
class HotspotController(private val context: Context) {
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private val mainHandler = Handler(Looper.getMainLooper())

    companion object {
        private val IGNORED_IFACES = listOf(
            "rmnet", "ccmni", "pdp", "ppp", "tun", "tap", "dummy", "veth", "docker", "br-"
        )

        fun requiredHotspotPermissions(): Array<String> {
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES)
            } else {
                arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
            }
        }

        fun hasHotspotPermission(context: Context): Boolean {
            return requiredHotspotPermissions().all { perm ->
                ContextCompat.checkSelfPermission(context, perm) == PackageManager.PERMISSION_GRANTED
            }
        }

        fun isWifiConnected(context: Context): Boolean {
            val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                ?: return false
            val net = cm.activeNetwork ?: return false
            val caps = cm.getNetworkCapabilities(net) ?: return false
            return caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)
        }

        private fun isPrivateOrLinkLocal(addr: Inet4Address): Boolean {
            if (addr.isLoopbackAddress) return false
            return addr.isSiteLocalAddress || addr.isLinkLocalAddress
        }

        /**
         * Inspects live network interfaces to find the real hotspot IPv4 assigned by Android
         * (e.g., ap0, swlan0, softap0, wlan1) without assuming 192.168.43.1.
         */
        fun detectHotspotIpv4(): String? {
            return try {
                val ifaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                var softApIp: String? = null
                var secondaryWlanIp: String? = null
                var primaryWlanIp: String? = null
                for (iface in ifaces) {
                    if (!iface.isUp || iface.isLoopback) continue
                    val name = iface.name.lowercase()
                    if (IGNORED_IFACES.any { name.contains(it) }) continue
                    for (addr in iface.inetAddresses.toList()) {
                        if (addr !is Inet4Address || !isPrivateOrLinkLocal(addr)) continue
                        val ip = addr.hostAddress ?: continue
                        when {
                            name.startsWith("ap") || name.startsWith("swlan") || name.startsWith("softap") || name.startsWith("p2p") ->
                                if (softApIp == null) softApIp = ip
                            name.startsWith("wlan") && name != "wlan0" ->
                                if (secondaryWlanIp == null) secondaryWlanIp = ip
                            name == "wlan0" ->
                                if (primaryWlanIp == null) primaryWlanIp = ip
                        }
                    }
                }
                softApIp ?: secondaryWlanIp ?: primaryWlanIp
            } catch (_: Exception) {
                null
            }
        }

        /** Discovers the active local Wi-Fi IPv4 (ignoring cellular and VPN interfaces). */
        fun detectWifiIpv4(): String? {
            return try {
                val ifaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                var wlanIp: String? = null
                var fallback: String? = null
                for (iface in ifaces) {
                    if (!iface.isUp || iface.isLoopback) continue
                    val name = iface.name.lowercase()
                    if (IGNORED_IFACES.any { name.contains(it) }) continue
                    for (addr in iface.inetAddresses.toList()) {
                        if (addr !is Inet4Address || !isPrivateOrLinkLocal(addr)) continue
                        val ip = addr.hostAddress ?: continue
                        if (name.startsWith("wlan") || name.startsWith("eth")) {
                            if (wlanIp == null) wlanIp = ip
                        } else if (fallback == null) {
                            fallback = ip
                        }
                    }
                }
                wlanIp ?: fallback
            } catch (_: Exception) {
                null
            }
        }
    }

    fun startLocalOnlyHotspot(
        onStarted: (ssid: String, password: String, ip: String) -> Unit,
        onError: (String) -> Unit
    ) {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        if (wifi == null) {
            onError("Wi-Fi service is unavailable on this device.")
            return
        }
        if (!hasHotspotPermission(context)) {
            onError("Hotspot permission is required before starting Android Hotspot.")
            return
        }
        stopHotspot()

        try {
            wifi.startLocalOnlyHotspot(object : WifiManager.LocalOnlyHotspotCallback() {
                override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                    reservation = res
                    val (ssid, pass) = extractCredentials(res)
                    pollHotspotIp(attemptsLeft = 20, ssid = ssid, password = pass, onStarted = onStarted, onError = onError)
                }

                override fun onStopped() {
                    reservation = null
                }

                override fun onFailed(reason: Int) {
                    reservation = null
                    val detail = when (reason) {
                        ERROR_TETHERING_DISALLOWED -> "Hotspot is restricted by device policy."
                        ERROR_INCOMPATIBLE_MODE -> "Turn off your regular hotspot or Wi-Fi sharing first and try again."
                        ERROR_NO_CHANNEL -> "No Wi-Fi channel available for hotspot."
                        else -> "Could not start Android LocalOnlyHotspot (code $reason). Try Existing Wi-Fi mode instead."
                    }
                    onError(detail)
                }
            }, mainHandler)
        } catch (e: SecurityException) {
            onError("Permission denied starting hotspot: ${e.message}")
        } catch (e: Throwable) {
            onError("Hotspot error: ${e.message}")
        }
    }

    private fun pollHotspotIp(
        attemptsLeft: Int,
        ssid: String,
        password: String,
        onStarted: (String, String, String) -> Unit,
        onError: (String) -> Unit
    ) {
        val ip = detectHotspotIpv4()
        if (ip != null && ip != "0.0.0.0") {
            onStarted(ssid, password, ip)
            return
        }
        if (attemptsLeft <= 0) {
            stopHotspot()
            onError("Hotspot started, but Android did not assign an IPv4 interface address. Try Existing Wi-Fi mode.")
            return
        }
        mainHandler.postDelayed({
            pollHotspotIp(attemptsLeft - 1, ssid, password, onStarted, onError)
        }, 250L)
    }

    @Suppress("DEPRECATION")
    private fun extractCredentials(res: WifiManager.LocalOnlyHotspotReservation): Pair<String, String> {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val cfg = res.softApConfiguration
                val ssid = cfg.ssid?.ifBlank { "AndroidShare" } ?: "AndroidShare"
                val pass = cfg.passphrase.orEmpty()
                ssid to pass
            } else {
                val cfg = res.wifiConfiguration
                val ssid = cfg?.SSID?.trim('"')?.ifBlank { "AndroidShare" } ?: "AndroidShare"
                val pass = cfg?.preSharedKey?.trim('"').orEmpty()
                ssid to pass
            }
        } catch (_: Throwable) {
            "AndroidShare" to ""
        }
    }

    fun stopHotspot() {
        try {
            reservation?.close()
        } catch (_: Throwable) {
        } finally {
            reservation = null
        }
    }
}
