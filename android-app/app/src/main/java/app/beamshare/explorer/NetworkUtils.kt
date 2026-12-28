package app.beamshare.explorer

import java.net.Inet4Address
import java.net.NetworkInterface
import java.security.SecureRandom

object NetworkUtils {
    private val rng = SecureRandom()
    private val IGNORED_IFACES = listOf(
        "rmnet", "ccmni", "pdp", "ppp", "tun", "tap", "dummy", "veth", "docker", "br-"
    )

    fun generatePin(): String = String.format("%06d", rng.nextInt(1_000_000))

    /**
     * Returns the preferred local IPv4 address (prioritizing Wi-Fi / hotspot interfaces
     * and ignoring cellular/VPN interfaces like rmnet0 or tun0).
     */
    fun getLocalIpv4(): String {
        return try {
            val interfaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
            var fallback: String? = null
            for (iface in interfaces) {
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.lowercase()
                if (IGNORED_IFACES.any { name.contains(it) }) continue
                for (addr in iface.inetAddresses.toList()) {
                    if (addr is Inet4Address && !addr.isLoopbackAddress && !addr.isLinkLocalAddress) {
                        val ip = addr.hostAddress ?: continue
                        if (name.startsWith("wlan") || name.startsWith("ap") || name.startsWith("swlan") || name.startsWith("softap")) {
                            return ip
                        }
                        if (fallback == null) fallback = ip
                    }
                }
            }
            fallback ?: "0.0.0.0"
        } catch (_: Exception) {
            "0.0.0.0"
        }
    }
}
