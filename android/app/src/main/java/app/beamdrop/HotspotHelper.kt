package app.beamdrop

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings

/**
 * Helper to launch an offline Local-Only Hotspot (no internet/cellular data needed)
 * so a Windows PC can connect directly to the phone's Wi-Fi network.
 */
class HotspotHelper(private val context: Context) {
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null

    data class HotspotInfo(
        val ssid: String,
        val passphrase: String,
    )

    @SuppressLint("MissingPermission")
    fun startOfflineHotspot(
        onStarted: (HotspotInfo) -> Unit,
        onError: (String) -> Unit,
    ) {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        if (reservation != null) {
            reservation?.let { extractInfo(it)?.let(onStarted) }
            return
        }
        try {
            wifi.startLocalOnlyHotspot(
                object : WifiManager.LocalOnlyHotspotCallback() {
                    override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                        reservation = res
                        val info = extractInfo(res)
                        if (info != null) {
                            onStarted(info)
                        } else {
                            onError("Hotspot started, check Android Wi-Fi settings for SSID.")
                        }
                    }

                    override fun onStopped() {
                        reservation = null
                    }

                    override fun onFailed(reason: Int) {
                        reservation = null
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
