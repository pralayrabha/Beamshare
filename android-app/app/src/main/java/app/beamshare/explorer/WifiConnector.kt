package app.beamshare.explorer

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build

/**
 * Android Wi-Fi connection adapter for Scenario C (Android -> Android).
 * Uses `WifiNetworkSpecifier` + `ConnectivityManager.requestNetwork()` on Android 10+ (API 29+)
 * to connect directly to another phone's Local-Only Hotspot without leaving X-Share.
 */
class WifiConnector(private val context: Context) {
    private var activeCallback: ConnectivityManager.NetworkCallback? = null
    @Volatile
    var boundNetwork: Network? = null
        private set

    fun connectToHotspot(
        ssid: String,
        password: String,
        onConnected: (Network) -> Unit,
        onError: (String) -> Unit
    ) {
        disconnect()
        if (ssid.isBlank()) {
            onError("Missing target hotspot SSID.")
            return
        }
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            onError("Automatic hotspot join requires Android 10+. Connect to '$ssid' in Wi-Fi Settings.")
            return
        }
        val cm = context.applicationContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        if (cm == null) {
            onError("ConnectivityManager unavailable.")
            return
        }
        try {
            val specBuilder = WifiNetworkSpecifier.Builder().setSsid(ssid)
            if (password.isNotEmpty()) {
                specBuilder.setWpa2Passphrase(password)
            }
            val request = NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .setNetworkSpecifier(specBuilder.build())
                .build()

            val callback = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    boundNetwork = network
                    try {
                        cm.bindProcessToNetwork(network)
                    } catch (_: Throwable) {
                    }
                    onConnected(network)
                }

                override fun onUnavailable() {
                    disconnect()
                    onError("Could not connect to '$ssid'. Confirm the sender's hotspot is active.")
                }

                override fun onLost(network: Network) {
                    if (boundNetwork == network) {
                        boundNetwork = null
                        try {
                            cm.bindProcessToNetwork(null)
                        } catch (_: Throwable) {
                        }
                    }
                }
            }
            activeCallback = callback
            cm.requestNetwork(request, callback, 25_000)
        } catch (e: SecurityException) {
            onError("Location / Nearby Wi-Fi permission required to join '$ssid'.")
        } catch (e: Throwable) {
            onError("Wi-Fi join error: ${e.message}")
        }
    }

    fun disconnect() {
        val cm = context.applicationContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        try {
            cm?.bindProcessToNetwork(null)
        } catch (_: Throwable) {
        }
        val cb = activeCallback
        activeCallback = null
        boundNetwork = null
        if (cb != null) {
            try {
                cm?.unregisterNetworkCallback(cb)
            } catch (_: Throwable) {
            }
        }
    }
}
