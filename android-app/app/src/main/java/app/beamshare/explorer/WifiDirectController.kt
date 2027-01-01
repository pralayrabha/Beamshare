package app.beamshare.explorer

import android.annotation.SuppressLint
import android.content.Context
import android.net.wifi.WifiManager
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pGroup
import android.net.wifi.p2p.WifiP2pManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import java.net.Inet4Address
import java.net.NetworkInterface
import java.security.SecureRandom

/**
 * Creates a temporary Wi-Fi Direct (P2P) Group Owner network on Android:
 * - Requests **5 GHz** first on Android 10+ (API 29+) for high throughput, falling back
 *   automatically to `GROUP_OWNER_BAND_AUTO` if the device lacks 5 GHz P2P GO support.
 * - Uses the shortest legal WPA2 passphrase (**8 random digits** — IEEE 802.11 WPA2 and
 *   Android `WifiP2pConfig.Builder.setPassphrase()` strictly reject < 8 characters).
 * - Exposes `checkConnectedClients()` using `WifiP2pGroup.clientList` so Windows joining
 *   is detected reliably even when Android SELinux restricts `/proc/net/arp`.
 */
class WifiDirectController(private val context: Context) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val rng = SecureRandom()
    private var manager: WifiP2pManager? = null
    private var channel: WifiP2pManager.Channel? = null
    @Volatile
    private var active: Boolean = false
    @Volatile
    private var activeBandLabel: String = ""

    companion object {
        private const val TAG_CHARS = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"

        fun detectP2pIpv4(): String? {
            return try {
                val ifaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                for (iface in ifaces) {
                    if (!iface.isUp || iface.isLoopback) continue
                    val name = iface.name.lowercase()
                    if (name.startsWith("p2p") || name.startsWith("wlan1") || name.startsWith("ap")) {
                        for (addr in iface.inetAddresses.toList()) {
                            if (addr is Inet4Address && !addr.isLoopbackAddress && (addr.isSiteLocalAddress || addr.isLinkLocalAddress)) {
                                return addr.hostAddress
                            }
                        }
                    }
                }
                null
            } catch (_: Throwable) {
                null
            }
        }
    }

    private fun generateShortPassphrase8(): String {
        val sb = StringBuilder(8)
        repeat(8) {
            sb.append(rng.nextInt(10))
        }
        return sb.toString()
    }

    private fun generateNetworkName(): String {
        val c1 = TAG_CHARS[rng.nextInt(TAG_CHARS.length)]
        val c2 = TAG_CHARS[rng.nextInt(TAG_CHARS.length)]
        return "DIRECT-$c1$c2-XShare"
    }

    private fun ensureChannel(): Pair<WifiP2pManager, WifiP2pManager.Channel>? {
        val existingMgr = manager
        val existingCh = channel
        if (existingMgr != null && existingCh != null) {
            return existingMgr to existingCh
        }
        val mgr = context.applicationContext.getSystemService(Context.WIFI_P2P_SERVICE) as? WifiP2pManager
            ?: return null
        val ch = try {
            mgr.initialize(context.applicationContext, Looper.getMainLooper()) {
                active = false
            }
        } catch (_: Throwable) {
            return null
        } ?: return null
        manager = mgr
        channel = ch
        return mgr to ch
    }

    @SuppressLint("MissingPermission")
    fun startGroup(
        onStarted: (ssid: String, password: String, ip: String, bandLabel: String) -> Unit,
        onError: (String) -> Unit
    ) {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        if (wifi == null || !wifi.isWifiEnabled) {
            onError("Turn ON Wi-Fi first to create a Wi-Fi Direct group (Mobile Hotspot is not needed).")
            return
        }
        if (!HotspotController.hasHotspotPermission(context) && !HotspotController.hasNearbyWifiPermission(context)) {
            onError("Grant Nearby Wi-Fi & Precise Location permissions to start Wi-Fi Direct.")
            return
        }
        val (mgr, ch) = ensureChannel() ?: run {
            onError("Wi-Fi Direct service is unavailable on this device.")
            return
        }

        // Clean up any stale P2P group first, then create a fresh 5 GHz group (auto fallback).
        try {
            mgr.removeGroup(ch, object : WifiP2pManager.ActionListener {
                override fun onSuccess() {
                    mainHandler.postDelayed({
                        createGroupAttempt(mgr, ch, try5Ghz = true, onStarted = onStarted, onError = onError)
                    }, 180L)
                }

                override fun onFailure(reason: Int) {
                    createGroupAttempt(mgr, ch, try5Ghz = true, onStarted = onStarted, onError = onError)
                }
            })
        } catch (_: Throwable) {
            createGroupAttempt(mgr, ch, try5Ghz = true, onStarted = onStarted, onError = onError)
        }
    }

    @SuppressLint("MissingPermission")
    private fun createGroupAttempt(
        mgr: WifiP2pManager,
        ch: WifiP2pManager.Channel,
        try5Ghz: Boolean,
        onStarted: (ssid: String, password: String, ip: String, bandLabel: String) -> Unit,
        onError: (String) -> Unit
    ) {
        val fallbackSsid = generateNetworkName()
        val fallbackPass = generateShortPassphrase8()
        val bandLabel = if (try5Ghz && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) "5 GHz" else "Auto"

        val listener = object : WifiP2pManager.ActionListener {
            override fun onSuccess() {
                active = true
                activeBandLabel = bandLabel
                pollGroupAndIp(
                    mgr = mgr,
                    ch = ch,
                    attemptsLeft = 24,
                    fallbackSsid = fallbackSsid,
                    fallbackPass = fallbackPass,
                    bandLabel = bandLabel,
                    onStarted = onStarted,
                    onError = onError
                )
            }

            override fun onFailure(reason: Int) {
                if (try5Ghz && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    createGroupAttempt(mgr, ch, try5Ghz = false, onStarted = onStarted, onError = onError)
                    return
                }
                active = false
                val locHint = if (!HotspotController.isLocationEnabled(context)) {
                    " Turn ON Location (GPS) and retry."
                } else {
                    ""
                }
                val msg = when (reason) {
                    WifiP2pManager.P2P_UNSUPPORTED -> "Wi-Fi Direct is not supported on this device."
                    WifiP2pManager.BUSY -> "Wi-Fi Direct is busy — turn off any active hotspot/cast and try again."
                    else -> "Wi-Fi Direct group creation failed (code $reason).$locHint"
                }
                onError(msg)
            }
        }

        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val band = if (try5Ghz) {
                    WifiP2pConfig.GROUP_OWNER_BAND_5GHZ
                } else {
                    WifiP2pConfig.GROUP_OWNER_BAND_AUTO
                }
                val cfg = WifiP2pConfig.Builder()
                    .setNetworkName(fallbackSsid)
                    .setPassphrase(fallbackPass)
                    .enablePersistentMode(false)
                    .setGroupOperatingBand(band)
                    .build()
                mgr.createGroup(ch, cfg, listener)
            } else {
                mgr.createGroup(ch, listener)
            }
        } catch (e: SecurityException) {
            active = false
            val reason = e.message?.trim()?.take(120).orEmpty()
            val extra = if (reason.isNotEmpty()) " ($reason)" else ""
            onError("Android blocked Wi-Fi Direct creation — grant Nearby Devices & Precise Location$extra.")
        } catch (e: Throwable) {
            if (try5Ghz && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                createGroupAttempt(mgr, ch, try5Ghz = false, onStarted = onStarted, onError = onError)
            } else {
                active = false
                onError("Wi-Fi Direct error: ${e.message}")
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun pollGroupAndIp(
        mgr: WifiP2pManager,
        ch: WifiP2pManager.Channel,
        attemptsLeft: Int,
        fallbackSsid: String,
        fallbackPass: String,
        bandLabel: String,
        onStarted: (ssid: String, password: String, ip: String, bandLabel: String) -> Unit,
        onError: (String) -> Unit
    ) {
        if (!active) return
        try {
            mgr.requestGroupInfo(ch) { grp: WifiP2pGroup? ->
                val ssid = grp?.networkName?.takeIf { it.isNotBlank() } ?: fallbackSsid
                val pass = grp?.passphrase?.takeIf { it.isNotBlank() } ?: fallbackPass
                mgr.requestConnectionInfo(ch) { info ->
                    val infoIp = info?.groupOwnerAddress?.hostAddress
                        ?.takeIf { it.isNotBlank() && it != "0.0.0.0" && !it.startsWith("127.") }
                    val ifaceIp = detectP2pIpv4()
                    val resolvedIp = infoIp ?: ifaceIp
                    if (!resolvedIp.isNullOrBlank()) {
                        val realBand = if (grp != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && grp.frequency >= 5000) {
                            "5 GHz"
                        } else if (grp != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && grp.frequency in 2400..2500) {
                            "2.4 GHz"
                        } else {
                            bandLabel
                        }
                        activeBandLabel = realBand
                        onStarted(ssid, pass, resolvedIp, realBand)
                    } else if (attemptsLeft <= 0) {
                        stopGroup()
                        onError("Wi-Fi Direct started, but Android did not assign an IPv4 address yet.")
                    } else {
                        mainHandler.postDelayed({
                            pollGroupAndIp(mgr, ch, attemptsLeft - 1, ssid, pass, bandLabel, onStarted, onError)
                        }, 250L)
                    }
                }
            }
        } catch (e: Throwable) {
            if (attemptsLeft <= 0) {
                stopGroup()
                onError("Failed reading Wi-Fi Direct group info: ${e.message}")
            } else {
                mainHandler.postDelayed({
                    pollGroupAndIp(mgr, ch, attemptsLeft - 1, fallbackSsid, fallbackPass, bandLabel, onStarted, onError)
                }, 250L)
            }
        }
    }

    @SuppressLint("MissingPermission")
    fun checkConnectedClients(onResult: (Int) -> Unit) {
        if (!active) {
            onResult(0)
            return
        }
        val mgr = manager ?: return onResult(0)
        val ch = channel ?: return onResult(0)
        try {
            mgr.requestGroupInfo(ch) { grp: WifiP2pGroup? ->
                onResult(grp?.clientList?.size ?: 0)
            }
        } catch (_: Throwable) {
            onResult(0)
        }
    }

    fun stopGroup() {
        active = false
        activeBandLabel = ""
        val mgr = manager
        val ch = channel
        if (mgr != null && ch != null) {
            try {
                mgr.removeGroup(ch, null)
            } catch (_: Throwable) {
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1 && ch != null) {
            try {
                ch.close()
            } catch (_: Throwable) {
            }
        }
        channel = null
    }
}
