package app.beamshare.explorer

import android.Manifest
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.core.content.ContextCompat
import java.net.Inet4Address
import java.net.NetworkInterface

/**
 * Detects an active Android Mobile Hotspot (zero permissions needed!), opens system Hotspot
 * settings, discovers dynamic local IPv4 addresses (never assumes 192.168.43.1), and optionally
 * starts LocalOnlyHotspot only as a fallback when explicitly requested.
 */
class HotspotController(private val context: Context) {
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private val mainHandler = Handler(Looper.getMainLooper())

    companion object {
        private val IGNORED_IFACES = listOf(
            "rmnet", "ccmni", "pdp", "ppp", "tun", "tap", "dummy", "veth", "docker", "br-"
        )

        fun requiredHotspotPermissions(): Array<String> {
            // Some Android 13+ OEM ROMs still check ACCESS_FINE_LOCATION inside startLocalOnlyHotspot.
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                arrayOf(
                    Manifest.permission.NEARBY_WIFI_DEVICES,
                    Manifest.permission.ACCESS_FINE_LOCATION
                )
            } else {
                arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
            }
        }

        fun hasNearbyWifiPermission(context: Context): Boolean {
            return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                ContextCompat.checkSelfPermission(context, Manifest.permission.NEARBY_WIFI_DEVICES) ==
                    PackageManager.PERMISSION_GRANTED
            } else {
                true
            }
        }

        fun hasFineLocationPermission(context: Context): Boolean {
            return ContextCompat.checkSelfPermission(context, Manifest.permission.ACCESS_FINE_LOCATION) ==
                PackageManager.PERMISSION_GRANTED
        }

        fun hasHotspotPermission(context: Context): Boolean {
            // Require both on Android 13+ before skipping the permission prompt so OEM ROMs
            // (ColorOS / RealmeUI / OxygenOS / OneUI) that check ACCESS_FINE_LOCATION still prompt cleanly.
            return hasNearbyWifiPermission(context) && hasFineLocationPermission(context)
        }

        fun isLocationEnabled(context: Context): Boolean {
            return try {
                val lm = context.getSystemService(Context.LOCATION_SERVICE) as? android.location.LocationManager
                    ?: return true
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    lm.isLocationEnabled
                } else {
                    @Suppress("DEPRECATION")
                    Settings.Secure.getInt(context.contentResolver, Settings.Secure.LOCATION_MODE) !=
                        Settings.Secure.LOCATION_MODE_OFF
                }
            } catch (_: Throwable) {
                true
            }
        }

        fun openLocationSettings(context: Context) {
            try {
                context.startActivity(
                    Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                )
            } catch (_: Throwable) {
            }
        }

        fun openAppSettings(context: Context) {
            try {
                context.startActivity(
                    Intent(
                        Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        android.net.Uri.fromParts("package", context.packageName, null)
                    ).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                )
            } catch (_: Throwable) {
            }
        }

        fun isWifiConnected(context: Context): Boolean {
            return try {
                val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                if (cm != null) {
                    val activeCaps = cm.activeNetwork?.let { cm.getNetworkCapabilities(it) }
                    if (activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true) {
                        return true
                    }
                    // On Android 10+, an offline Wi-Fi/hotspot with mobile data ON is not activeNetwork,
                    // yet it still appears in allNetworks with TRANSPORT_WIFI.
                    @Suppress("DEPRECATION")
                    for (net in cm.allNetworks) {
                        if (cm.getNetworkCapabilities(net)?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true) {
                            return true
                        }
                    }
                }
                detectWifiIpv4() != null
            } catch (_: Throwable) {
                detectWifiIpv4() != null
            }
        }

        /**
         * Returns true when the phone's regular Mobile Hotspot / SoftAP appears to be enabled.
         * Uses WifiManager reflection plus strict hotspot-interface inspection (no location perm needed).
         */
        fun isHotspotEnabled(context: Context): Boolean {
            try {
                val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                if (wm != null) {
                    try {
                        val m = wm.javaClass.getDeclaredMethod("isWifiApEnabled")
                        m.isAccessible = true
                        if (m.invoke(wm) == true) return true
                    } catch (_: Throwable) {
                    }
                    try {
                        val m = wm.javaClass.getDeclaredMethod("getWifiApState")
                        m.isAccessible = true
                        val st = m.invoke(wm) as? Int
                        // 13 == WifiManager.WIFI_AP_STATE_ENABLED
                        if (st == 13) return true
                    } catch (_: Throwable) {
                    }
                }
            } catch (_: Throwable) {
            }
            return detectStrictHotspotIpv4() != null
        }

        /** Opens Android's Hotspot & Tethering settings screen with safe fallbacks. */
        fun openHotspotSettings(context: Context) {
            val intents = listOf(
                Intent().setComponent(
                    ComponentName("com.android.settings", "com.android.settings.TetherSettings")
                ),
                Intent("android.settings.TETHER_SETTINGS"),
                Intent(Settings.ACTION_WIRELESS_SETTINGS),
                Intent(Settings.ACTION_WIFI_SETTINGS)
            )
            for (intent in intents) {
                try {
                    intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    context.startActivity(intent)
                    return
                } catch (_: Throwable) {
                }
            }
        }

        private fun isPrivateOrLinkLocal(addr: Inet4Address): Boolean {
            if (addr.isLoopbackAddress) return false
            return addr.isSiteLocalAddress || addr.isLinkLocalAddress
        }

        /**
         * Strictly checks SoftAP / tethering interfaces (ap*, swlan*, softap*, p2p*, rndis*, wlan1+)
         * so a normal home Wi-Fi connection on wlan0 is not mistaken for an active hotspot.
         */
        fun detectStrictHotspotIpv4(): String? {
            return try {
                val ifaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                var softApIp: String? = null
                var secondaryWlanIp: String? = null
                for (iface in ifaces) {
                    if (!iface.isUp || iface.isLoopback) continue
                    val name = iface.name.lowercase()
                    if (IGNORED_IFACES.any { name.contains(it) }) continue
                    for (addr in iface.inetAddresses.toList()) {
                        if (addr !is Inet4Address || !isPrivateOrLinkLocal(addr)) continue
                        val ip = addr.hostAddress ?: continue
                        when {
                            name.startsWith("ap") || name.startsWith("swlan") ||
                                name.startsWith("softap") || name.startsWith("p2p") ||
                                name.startsWith("rndis") || name.startsWith("tether") ->
                                if (softApIp == null) softApIp = ip
                            name.startsWith("wlan") && name != "wlan0" ->
                                if (secondaryWlanIp == null) secondaryWlanIp = ip
                        }
                    }
                }
                softApIp ?: secondaryWlanIp
            } catch (_: Exception) {
                null
            }
        }

        /**
         * Inspects live network interfaces to find the real hotspot IPv4 assigned by Android
         * (e.g., ap0, swlan0, softap0, wlan1, or wlan0 when hosting) without assuming 192.168.43.1.
         */
        fun detectHotspotIpv4(): String? {
            detectStrictHotspotIpv4()?.let { return it }
            return try {
                val ifaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                for (iface in ifaces) {
                    if (!iface.isUp || iface.isLoopback) continue
                    val name = iface.name.lowercase()
                    if (name == "wlan0") {
                        for (addr in iface.inetAddresses.toList()) {
                            if (addr is Inet4Address && isPrivateOrLinkLocal(addr)) {
                                return addr.hostAddress
                            }
                        }
                    }
                }
                null
            } catch (_: Exception) {
                null
            }
        }

        /** Discovers the active local Wi-Fi or hotspot IPv4 (ignoring cellular and VPN interfaces). */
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
        /**
         * Best-effort detection of clients connected to the phone's hotspot Wi-Fi
         * (reads /proc/net/arp on non-restricted ROMs; falls back cleanly if blocked by SELinux).
         */
        fun detectConnectedHotspotClients(): List<String> {
            val out = ArrayList<String>()
            try {
                val f = java.io.File("/proc/net/arp")
                if (!f.canRead()) return out
                f.readLines().drop(1).forEach { line ->
                    val cols = line.trim().split(Regex("\\s+"))
                    if (cols.size >= 6) {
                        val ip = cols[0]
                        val flags = cols[2]
                        val mac = cols[3]
                        val dev = cols[5].lowercase()
                        val isHotspotDev = dev.startsWith("ap") || dev.startsWith("swlan") ||
                            dev.startsWith("softap") || dev.startsWith("wlan") || dev.startsWith("p2p")
                        if (isHotspotDev && flags != "0x0" && mac != "00:00:00:00:00:00" && ip.contains('.')) {
                            out.add(ip)
                        }
                    }
                }
            } catch (_: Throwable) {
            }
            return out
        }
    }

    /**
     * Prefers an already-enabled Mobile Hotspot (zero permissions required!), otherwise falls back
     * to LocalOnlyHotspot only if runtime permissions are granted.
     */
    fun useActiveHotspotOrStart(
        onStarted: (ssid: String, password: String, ip: String, isSystemHotspot: Boolean) -> Unit,
        onError: (String) -> Unit
    ) {
        val activeIp = detectStrictHotspotIpv4()
            ?: if (isHotspotEnabled(context)) detectHotspotIpv4() else null
        if (!activeIp.isNullOrBlank()) {
            onStarted("", "", activeIp, true)
            return
        }

        if (!hasHotspotPermission(context)) {
            onError("Turn on your phone's Mobile Hotspot first (no Location permission needed), then tap Continue.")
            return
        }

        startLocalOnlyHotspot(
            onStarted = { ssid, pass, ip -> onStarted(ssid, pass, ip, false) },
            onError = onError
        )
    }

    /**
     * Starts Android Local-Only Hotspot first (reservation stays active until `stopHotspot()`),
     * falling back automatically to an already-enabled Mobile Hotspot if LOHS is unavailable or denied.
     */
    fun startLocalOnlyHotspotFirst(
        onStarted: (ssid: String, password: String, ip: String, isSystemHotspot: Boolean) -> Unit,
        onError: (String) -> Unit
    ) {
        if (hasHotspotPermission(context) || hasNearbyWifiPermission(context)) {
            startLocalOnlyHotspot(
                onStarted = { ssid, pass, ip -> onStarted(ssid, pass, ip, false) },
                onError = { err ->
                    val activeIp = detectStrictHotspotIpv4()
                        ?: if (isHotspotEnabled(context)) detectHotspotIpv4() else null
                    if (!activeIp.isNullOrBlank()) {
                        onStarted("", "", activeIp, true)
                    } else {
                        onError(err)
                    }
                }
            )
            return
        }
        useActiveHotspotOrStart(onStarted, onError)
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
        if (!hasHotspotPermission(context) && !hasNearbyWifiPermission(context)) {
            onError("Grant Nearby Wi-Fi & Precise Location permissions to create a hotspot, or enable Mobile Hotspot in Settings.")
            return
        }
        if (!isLocationEnabled(context) && !hasFineLocationPermission(context)) {
            onError("Turn ON Location (GPS) and grant Precise Location permission so Android can create a local Wi-Fi hotspot, or enable Mobile Hotspot in Settings.")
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
                    // If regular hotspot turned out to be active, use it directly!
                    val existingIp = detectStrictHotspotIpv4() ?: detectHotspotIpv4()
                    if (reason == ERROR_INCOMPATIBLE_MODE && !existingIp.isNullOrBlank()) {
                        onStarted("", "", existingIp)
                        return
                    }
                    val detail = when (reason) {
                        ERROR_TETHERING_DISALLOWED -> "Hotspot is restricted by device policy."
                        ERROR_INCOMPATIBLE_MODE -> "Turn on your regular Mobile Hotspot directly and tap Continue."
                        ERROR_NO_CHANNEL -> "No Wi-Fi channel available for hotspot."
                        else -> "Could not auto-start hotspot (code $reason). Turn on Mobile Hotspot manually and tap Continue."
                    }
                    onError(detail)
                }
            }, mainHandler)
        } catch (e: SecurityException) {
            val existingIp = detectStrictHotspotIpv4()
            if (!existingIp.isNullOrBlank()) {
                onStarted("", "", existingIp)
            } else {
                val reason = e.message?.trim()?.take(140).orEmpty()
                val hint = when {
                    !isLocationEnabled(context) ->
                        "Location (GPS) is OFF. Turn ON Location to create a local hotspot, or open Mobile Hotspot."
                    !hasFineLocationPermission(context) ->
                        "Grant Precise Location permission (not Approximate) so Android allows creating a local hotspot, or open Mobile Hotspot."
                    !hasNearbyWifiPermission(context) ->
                        "Grant Nearby Devices permission so Android allows creating a local hotspot, or open Mobile Hotspot."
                    else ->
                        "Android blocked auto-hotspot creation."
                }
                val full = if (reason.isNotEmpty()) "$hint ($reason)" else hint
                onError(full)
            }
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
            onError("Hotspot started, but Android did not assign an IPv4 interface address. Turn on regular Mobile Hotspot or use Existing Wi-Fi mode.")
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
