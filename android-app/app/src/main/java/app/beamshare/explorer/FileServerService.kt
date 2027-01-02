package app.beamshare.explorer

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

data class ServerStatus(
    val running: Boolean = false,
    val pin: String = "",
    val port: Int = 8080,
    val rootPath: String = "",
    val bindIp: String = "",
    val hotspotSsid: String = "",
    val hotspotPassword: String = "",
    val isLocalOnlyHotspot: Boolean = false,
    val isWifiDirect: Boolean = false,
    val wifiDirectBand: String = "",
    val clientConnected: Boolean = false,
    val error: String? = null
)

/**
 * Foreground Service keeping the Rust Tokio/Axum HTTP + mDNS X-Share server alive reliably.
 */
class FileServerService : Service() {
    companion object {
        const val CHANNEL_ID = "xshare_server"
        const val NOTIFICATION_ID = 4780
        const val ACTION_START = "app.beamshare.explorer.START"
        const val ACTION_STOP = "app.beamshare.explorer.STOP"
        const val EXTRA_PIN = "pin"
        const val EXTRA_PORT = "port"
        const val EXTRA_ROOT_PATH = "root_path"
        const val EXTRA_START_HOTSPOT = "start_hotspot"

        private val _status = MutableStateFlow(ServerStatus())
        val status: StateFlow<ServerStatus> = _status.asStateFlow()

        private val pendingHistoryLock = Any()
        private val pendingHistoryJson = ArrayList<String>()
        private val _historyTick = MutableStateFlow(0L)
        val historyTick: StateFlow<Long> = _historyTick.asStateFlow()

        fun drainPendingHistoryJson(): List<String> = synchronized(pendingHistoryLock) {
            if (pendingHistoryJson.isEmpty()) return emptyList()
            val copy = ArrayList(pendingHistoryJson)
            pendingHistoryJson.clear()
            copy
        }

        fun enqueueHistoryJson(rawJson: String) {
            if (rawJson.length <= 2) return
            synchronized(pendingHistoryLock) {
                pendingHistoryJson.add(rawJson)
            }
            _historyTick.value = _historyTick.value + 1L
        }
    }

    private val executor = Executors.newSingleThreadExecutor()
    private val scheduler = Executors.newSingleThreadScheduledExecutor()
    private var pollTask: ScheduledFuture<*>? = null
    private var multicastLock: WifiManager.MulticastLock? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var hotspotController: HotspotController? = null
    private var wifiDirectController: WifiDirectController? = null
    @Volatile private var hotspotSsid: String = ""
    @Volatile private var hotspotPass: String = ""
    @Volatile private var hotspotIp: String = ""
    @Volatile private var isWifiDirectFlag: Boolean = false
    @Volatile private var wifiDirectBandStr: String = ""
    @Volatile private var lastCredProvider: (() -> BleTransport.CredentialProvider?)? = null

    override fun onCreate() {
        super.onCreate()
        hotspotController = HotspotController(applicationContext)
        wifiDirectController = WifiDirectController(applicationContext)
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopRustServer()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }

        val pin = intent?.getStringExtra(EXTRA_PIN)?.trim().orEmpty()
        val port = intent?.getIntExtra(EXTRA_PORT, 8080) ?: 8080
        val startHotspot = intent?.getBooleanExtra(EXTRA_START_HOTSPOT, false) ?: false
        val defaultRoot = Environment.getExternalStorageDirectory().absolutePath
        val requestedRoot = intent?.getStringExtra(EXTRA_ROOT_PATH)?.trim().orEmpty()
        val rootPath = requestedRoot.ifEmpty { defaultRoot }

        val ip = NetworkUtils.getLocalIpv4()
        startForeground(NOTIFICATION_ID, buildNotification(ip, port, pin, false))
        _status.value = ServerStatus(
            running = false,
            pin = pin,
            port = port,
            rootPath = rootPath,
            bindIp = ip,
            clientConnected = false,
            error = null
        )

        acquireMulticastLock()

        val launchServer: (String, Boolean, Boolean, String) -> Unit = { bindIp, isLohs, isP2p, band ->
            executor.execute {
                val (ok, err) = try {
                    val started = RustServerBridge.startServer(rootPath, pin, port)
                    if (started) true to null else false to "Could not start server on port $port (check folder permissions or port conflict)."
                } catch (e: UnsatisfiedLinkError) {
                    false to "Native library failed to load: ${e.message}"
                } catch (e: Throwable) {
                    false to "Server error: ${e.message}"
                }
                _status.value = ServerStatus(
                    running = ok,
                    pin = pin,
                    port = port,
                    rootPath = rootPath,
                    bindIp = bindIp,
                    hotspotSsid = if (ok && (isLohs || isP2p)) hotspotSsid else "",
                    hotspotPassword = if (ok && (isLohs || isP2p)) hotspotPass else "",
                    isLocalOnlyHotspot = ok && isLohs,
                    isWifiDirect = ok && isP2p,
                    wifiDirectBand = if (ok && isP2p) band else "",
                    clientConnected = false,
                    error = err
                )
                if (ok) {
                    val nm = getSystemService(NotificationManager::class.java)
                    nm?.notify(NOTIFICATION_ID, buildNotification(bindIp, port, pin, false))
                    val credProvider: () -> BleTransport.CredentialProvider? = {
                        val liveIp = hotspotIp.ifBlank { NetworkUtils.getLocalIpv4() }
                        BleTransport.CredentialProvider(
                            ssid = hotspotSsid,
                            password = hotspotPass,
                            hostIp = liveIp,
                            port = port,
                            networkChoice = when {
                                isWifiDirectFlag -> "wifi_direct"
                                hotspotSsid.isNotBlank() -> "android_local_only_hotspot"
                                else -> "existing_wifi"
                            }
                        )
                    }
                    lastCredProvider = credProvider
                    BleTransport.startHostAdvertising(
                        applicationContext,
                        hosting = true,
                        hotspotCapable = HotspotController.hasHotspotPermission(applicationContext),
                        provider = credProvider
                    )
                    startConnectionPolling(bindIp, port)
                } else {
                    wifiDirectController?.stopGroup()
                    hotspotController?.stopHotspot()
                    releaseMulticastLock()
                    stopForeground(STOP_FOREGROUND_REMOVE)
                    stopSelf()
                }
            }
        }

        if (startHotspot) {
            val activeSysIp = HotspotController.detectStrictHotspotIpv4()
                ?: if (HotspotController.isHotspotEnabled(applicationContext)) HotspotController.detectHotspotIpv4() else null
            if (!activeSysIp.isNullOrBlank()) {
                hotspotSsid = ""
                hotspotPass = ""
                hotspotIp = activeSysIp
                isWifiDirectFlag = false
                wifiDirectBandStr = ""
                launchServer(activeSysIp, false, false, "")
            } else {
                // Try 5 GHz Wi-Fi Direct first (short 8-digit key), then fall back to LocalOnlyHotspot.
                wifiDirectController?.startGroup(
                    onStarted = { ssid, pass, p2pIp, band ->
                        hotspotSsid = ssid
                        hotspotPass = pass
                        hotspotIp = p2pIp
                        isWifiDirectFlag = true
                        wifiDirectBandStr = band
                        launchServer(p2pIp, false, true, band)
                    },
                    onError = { p2pErr ->
                        hotspotController?.startLocalOnlyHotspotFirst(
                            onStarted = { ssid, pass, hsIp, isSystemHotspot ->
                                hotspotSsid = if (isSystemHotspot) "" else ssid
                                hotspotPass = if (isSystemHotspot) "" else pass
                                hotspotIp = hsIp
                                isWifiDirectFlag = false
                                wifiDirectBandStr = ""
                                launchServer(hsIp, !isSystemHotspot, false, "")
                            },
                            onError = { lohsErr ->
                                hotspotSsid = ""
                                hotspotPass = ""
                                hotspotIp = ""
                                isWifiDirectFlag = false
                                wifiDirectBandStr = ""
                                if (HotspotController.isWifiConnected(applicationContext) ||
                                    HotspotController.isHotspotEnabled(applicationContext)
                                ) {
                                    launchServer(ip, false, false, "")
                                } else {
                                    _status.value = ServerStatus(
                                        running = false,
                                        pin = pin,
                                        port = port,
                                        rootPath = rootPath,
                                        clientConnected = false,
                                        error = "$p2pErr  Fallback: $lohsErr"
                                    )
                                    releaseMulticastLock()
                                    stopForeground(STOP_FOREGROUND_REMOVE)
                                    stopSelf()
                                }
                            }
                        )
                    }
                )
            }
        } else {
            hotspotSsid = ""
            hotspotPass = ""
            hotspotIp = ""
            isWifiDirectFlag = false
            wifiDirectBandStr = ""
            launchServer(ip, false, false, "")
        }

        return START_STICKY
    }

    private fun startConnectionPolling(ip: String, port: Int) {
        pollTask?.cancel(false)
        pollTask = scheduler.scheduleAtFixedRate({
            val cur = _status.value
            if (!cur.running) return@scheduleAtFixedRate
            val connected = try {
                RustServerBridge.isClientConnected()
            } catch (_: Throwable) {
                false
            }
            val livePin = if (cur.pin.isEmpty()) "" else try {
                RustServerBridge.getCurrentPin().takeIf { it.length >= 4 } ?: cur.pin
            } catch (_: Throwable) {
                cur.pin
            }
            if (connected != cur.clientConnected || livePin != cur.pin) {
                if (connected != cur.clientConnected) {
                    if (connected) {
                        BleTransport.stopHostAdvertising()
                    } else if (cur.running) {
                        lastCredProvider?.let { prov ->
                            BleTransport.startHostAdvertising(
                                applicationContext,
                                hosting = true,
                                hotspotCapable = HotspotController.hasHotspotPermission(applicationContext),
                                provider = prov
                            )
                        }
                    }
                }
                _status.value = cur.copy(clientConnected = connected, pin = livePin)
                val nm = getSystemService(NotificationManager::class.java)
                nm?.notify(NOTIFICATION_ID, buildNotification(ip, port, livePin, connected))
            }
            val rawHistory = try {
                RustServerBridge.drainHistoryJson()
            } catch (_: Throwable) {
                "[]"
            }
            if (rawHistory.length > 2) {
                synchronized(pendingHistoryLock) {
                    pendingHistoryJson.add(rawHistory)
                }
                _historyTick.value = _historyTick.value + 1L
            }
        }, 1, 1200, TimeUnit.MILLISECONDS)
    }

    override fun onDestroy() {
        stopRustServer()
        scheduler.shutdownNow()
        executor.shutdownNow()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun stopRustServer() {
        pollTask?.cancel(false)
        pollTask = null
        val current = _status.value
        lastCredProvider = null
        BleTransport.stopHostAdvertising()
        try {
            RustServerBridge.stopServer()
        } catch (_: Throwable) {
            // Library may not have loaded yet.
        }
        wifiDirectController?.stopGroup()
        hotspotController?.stopHotspot()
        hotspotSsid = ""
        hotspotPass = ""
        hotspotIp = ""
        isWifiDirectFlag = false
        wifiDirectBandStr = ""
        _status.value = current.copy(
            running = false,
            clientConnected = false,
            pin = "",
            hotspotSsid = "",
            hotspotPassword = "",
            isLocalOnlyHotspot = false,
            isWifiDirect = false,
            wifiDirectBand = ""
        )
        releaseMulticastLock()
    }

    private fun acquireMulticastLock() {
        try {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            if (multicastLock == null) {
                multicastLock = wifi?.createMulticastLock("xshare-mdns")?.apply {
                    setReferenceCounted(false)
                }
            }
            multicastLock?.acquire()
        } catch (_: Exception) {
            // Best-effort for mDNS multicast packets on Android.
        }
        try {
            val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (wakeLock == null) {
                wakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "xshare:server_wake")?.apply {
                    setReferenceCounted(false)
                }
            }
            if (wakeLock?.isHeld == false) {
                wakeLock?.acquire(60L * 60L * 1000L)
            }
        } catch (_: Throwable) {
        }
        try {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                WifiManager.WIFI_MODE_FULL_LOW_LATENCY
            } else {
                @Suppress("DEPRECATION")
                WifiManager.WIFI_MODE_FULL_HIGH_PERF
            }
            if (wifiLock == null) {
                wifiLock = wifi?.createWifiLock(mode, "xshare:server_wifi")?.apply {
                    setReferenceCounted(false)
                }
            }
            if (wifiLock?.isHeld == false) {
                wifiLock?.acquire()
            }
        } catch (_: Throwable) {
        }
    }

    private fun releaseMulticastLock() {
        try {
            if (multicastLock?.isHeld == true) {
                multicastLock?.release()
            }
        } catch (_: Exception) {
        }
        try {
            if (wifiLock?.isHeld == true) {
                wifiLock?.release()
            }
        } catch (_: Throwable) {
        }
        try {
            if (wakeLock?.isHeld == true) {
                wakeLock?.release()
            }
        } catch (_: Throwable) {
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "X-Share",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Shows X-Share server status while file sharing is active"
            }
            getSystemService(NotificationManager::class.java)?.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(ip: String, port: Int, pin: String, connected: Boolean): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, FileServerService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val contentText = if (connected) {
            "Connected — file sharing active"
        } else {
            "http://$ip:$port/"
        }
        val largeIcon = BitmapFactory.decodeResource(resources, R.drawable.xshare_logo)
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_xshare)
            .setLargeIcon(largeIcon)
            .setContentTitle("X-Share Running")
            .setContentText(contentText)
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopIntent)
            .build()
    }
}
