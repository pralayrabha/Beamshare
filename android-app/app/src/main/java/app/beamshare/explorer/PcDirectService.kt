package app.beamshare.explorer

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.net.ConnectivityManager
import android.net.Network
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONArray
import org.json.JSONObject
import java.security.SecureRandom
import java.util.Locale
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

data class DirectSelectedFile(
    val id: String,
    val name: String,
    val uri: String,
    val size: Long,
    val mimeType: String,
    val modifiedUnix: Long
)

data class PcDirectState(
    val running: Boolean = false,
    val shareKind: String = "files", // "files" | "folder" | "storage"
    val rootLabel: String = "",
    val mode: String = "hotspot", // "hotspot" | "wifi"
    val hotspotSsid: String = "",
    val hotspotPassword: String = "",
    val bindIp: String = "",
    val port: Int = 0,
    val ftpPort: Int = 0,
    val username: String = "",
    val sessionPassword: String = "",
    val bufferSizeMb: Int = 2,
    val activeClientIp: String = "",
    val activeFile: String = "",
    val activeStreams: Int = 0,
    val currentFileBytes: Long = 0L,
    val currentFileSize: Long = 0L,
    val bytesTransferred: Long = 0L,
    val totalBytes: Long = 0L,
    val speedBps: Double = 0.0,
    val avgSpeedBps: Double = 0.0,
    val elapsedSecs: Long = 0L,
    val completedFiles: Int = 0,
    val totalFiles: Int = 0,
    val remainingTtlSecs: Long = 0L,
    val completed: Boolean = false,
    val expired: Boolean = false,
    val cancelled: Boolean = false,
    val isLocalOnlyHotspot: Boolean = false,
    val isWifiDirect: Boolean = false,
    val wifiDirectBand: String = "",
    val wifiClientConnected: Boolean = false,
    val ftpConnected: Boolean = false,
    val ftpRemainingSecs: Long = 0L,
    val networkWarning: String? = null,
    val error: String? = null
)

/**
 * Foreground Service managing PC Direct Transfer:
 * - Holds WakeLock + low-latency WifiLock so screen-off transfers stay alive and fast.
 * - Starts/stops Android LocalOnlyHotspot (when Hotspot mode is chosen).
 * - Monitors network disconnection via ConnectivityManager.NetworkCallback.
 * - Runs the temporary Rust WebDAV + HTML fallback server with unique credentials & TTL
 *   for Selected Files, a Selected Folder (filesystem or SAF tree), or Entire Storage.
 * - Cleans up server, credentials, hotspot, and locks on Stop, destroy, or task removal.
 */
class PcDirectService : Service() {
    companion object {
        const val CHANNEL_ID = "xshare_pc_direct"
        const val NOTIFICATION_ID = 4785
        const val ACTION_START = "app.beamshare.explorer.PC_DIRECT_START"
        const val ACTION_STOP = "app.beamshare.explorer.PC_DIRECT_STOP"

        const val EXTRA_MODE = "mode"
        const val EXTRA_SHARE_KIND = "share_kind"
        const val EXTRA_ROOT_PATH = "root_path"
        const val EXTRA_TREE_URI = "tree_uri"
        const val EXTRA_ROOT_LABEL = "root_label"
        const val EXTRA_BUFFER_MB = "buffer_mb"
        const val EXTRA_FILES_JSON = "files_json"
        const val EXTRA_PORT = "port"

        private const val DEFAULT_PORT = 8088
        private const val DEFAULT_FTP_PORT = 2121
        private const val SESSION_TTL_SECS = 30L * 60L

        private val rng = SecureRandom()
        private val PASS_CHARS = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789"

        private val _state = MutableStateFlow(PcDirectState())
        val state: StateFlow<PcDirectState> = _state.asStateFlow()

        fun generateSessionCredentials(): Pair<String, String> {
            val tag = (1..4).map { "0123456789abcdef"[rng.nextInt(16)] }.joinToString("")
            val pass = (1..12).map { PASS_CHARS[rng.nextInt(PASS_CHARS.length)] }.joinToString("")
            return "share-$tag" to pass
        }

        fun resetTerminalState() {
            val cur = _state.value
            if (!cur.running) {
                _state.value = PcDirectState(bufferSizeMb = cur.bufferSizeMb, shareKind = cur.shareKind)
            }
        }
    }

    private val executor = Executors.newSingleThreadExecutor()
    private val scheduler = Executors.newSingleThreadScheduledExecutor()
    private var pollTask: ScheduledFuture<*>? = null
    private var hotspotController: HotspotController? = null
    private var wifiDirectController: WifiDirectController? = null
    @Volatile private var p2pClientCount: Int = 0
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var activeMode: String = "hotspot"

    override fun onCreate() {
        super.onCreate()
        PcDirectBridge.initContext(applicationContext)
        hotspotController = HotspotController(applicationContext)
        wifiDirectController = WifiDirectController(applicationContext)
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopAll(userCancelled = true)
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }

        val mode = intent?.getStringExtra(EXTRA_MODE)?.ifBlank { "hotspot" } ?: "hotspot"
        val shareKind = intent?.getStringExtra(EXTRA_SHARE_KIND)?.ifBlank { "files" } ?: "files"
        val rootPath = intent?.getStringExtra(EXTRA_ROOT_PATH).orEmpty()
        val treeUri = intent?.getStringExtra(EXTRA_TREE_URI).orEmpty()
        val rootLabel = intent?.getStringExtra(EXTRA_ROOT_LABEL).orEmpty()
        val bufferMb = (intent?.getIntExtra(EXTRA_BUFFER_MB, 2) ?: 2).coerceIn(1, 4)
        val requestedPort = intent?.getIntExtra(EXTRA_PORT, DEFAULT_PORT) ?: DEFAULT_PORT
        val filesJson = intent?.getStringExtra(EXTRA_FILES_JSON).orEmpty()
        activeMode = mode

        val filesArr = try {
            if (filesJson.isBlank()) JSONArray() else JSONArray(filesJson)
        } catch (_: Exception) {
            JSONArray()
        }
        val hasRoot = rootPath.isNotBlank()
        val hasTree = treeUri.isNotBlank()
        if (!hasRoot && !hasTree && filesArr.length() == 0) {
            _state.value = PcDirectState(
                shareKind = shareKind,
                error = "Select files, a folder, or storage before starting PC Direct Transfer."
            )
            stopSelf()
            return START_NOT_STICKY
        }

        var totalBytes = 0L
        for (i in 0 until filesArr.length()) {
            totalBytes += filesArr.optJSONObject(i)?.optLong("size", 0L) ?: 0L
        }

        val (username, password) = "" to ""
        startForeground(NOTIFICATION_ID, buildNotification("Preparing PC Direct Transfer…", ""))
        acquireLocks()

        _state.value = PcDirectState(
            running = false,
            shareKind = shareKind,
            rootLabel = rootLabel,
            mode = mode,
            bufferSizeMb = bufferMb,
            username = username,
            sessionPassword = password,
            totalBytes = totalBytes,
            totalFiles = filesArr.length()
        )

        if (mode == "hotspot") {
            val activeSysIp = HotspotController.detectStrictHotspotIpv4()
                ?: if (HotspotController.isHotspotEnabled(applicationContext)) HotspotController.detectHotspotIpv4() else null
            if (!activeSysIp.isNullOrBlank()) {
                _state.value = _state.value.copy(
                    hotspotSsid = "",
                    hotspotPassword = "",
                    isLocalOnlyHotspot = false,
                    isWifiDirect = false,
                    wifiDirectBand = "",
                    bindIp = activeSysIp
                )
                launchRustServer(
                    activeSysIp, requestedPort, username, password, bufferMb,
                    shareKind, rootPath, treeUri, rootLabel, filesArr, totalBytes
                )
            } else {
                // Primary: 5 GHz Wi-Fi Direct Group Owner with shortest legal 8-digit WPA2 passphrase.
                // Fallback: LocalOnlyHotspot (or active Mobile Hotspot).
                wifiDirectController?.startGroup(
                    onStarted = { ssid, pass, ip, band ->
                        _state.value = _state.value.copy(
                            hotspotSsid = ssid,
                            hotspotPassword = pass,
                            isLocalOnlyHotspot = false,
                            isWifiDirect = true,
                            wifiDirectBand = band,
                            bindIp = ip
                        )
                        launchRustServer(
                            ip, requestedPort, username, password, bufferMb,
                            shareKind, rootPath, treeUri, rootLabel, filesArr, totalBytes
                        )
                    },
                    onError = { p2pErr ->
                        hotspotController?.startLocalOnlyHotspotFirst(
                            onStarted = { ssid, pass, ip, isSystemHotspot ->
                                _state.value = _state.value.copy(
                                    hotspotSsid = if (isSystemHotspot) "" else ssid,
                                    hotspotPassword = if (isSystemHotspot) "" else pass,
                                    isLocalOnlyHotspot = !isSystemHotspot,
                                    isWifiDirect = false,
                                    wifiDirectBand = "",
                                    bindIp = ip
                                )
                                launchRustServer(
                                    ip, requestedPort, username, password, bufferMb,
                                    shareKind, rootPath, treeUri, rootLabel, filesArr, totalBytes
                                )
                            },
                            onError = { lohsErr ->
                                _state.value = PcDirectState(
                                    shareKind = shareKind,
                                    mode = mode,
                                    bufferSizeMb = bufferMb,
                                    error = "$p2pErr  Fallback: $lohsErr"
                                )
                                releaseLocks()
                                stopForeground(STOP_FOREGROUND_REMOVE)
                                stopSelf()
                            }
                        )
                    }
                )
            }
        } else {
            val ip = HotspotController.detectWifiIpv4()
            if (ip.isNullOrBlank()) {
                _state.value = PcDirectState(
                    shareKind = shareKind,
                    mode = mode,
                    bufferSizeMb = bufferMb,
                    error = "Connect Android to a local Wi-Fi network first (or switch to Android Hotspot mode)."
                )
                releaseLocks()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return START_NOT_STICKY
            }
            registerWifiMonitor()
            launchRustServer(
                ip, requestedPort, username, password, bufferMb,
                shareKind, rootPath, treeUri, rootLabel, filesArr, totalBytes
            )
        }

        return START_NOT_STICKY
    }

    private fun launchRustServer(
        bindIp: String,
        preferredPort: Int,
        username: String,
        password: String,
        bufferMb: Int,
        shareKind: String,
        rootPath: String,
        treeUri: String,
        rootLabel: String,
        filesArr: JSONArray,
        totalBytes: Long
    ) {
        executor.execute {
            val cfgObj = JSONObject()
                .put("bind_ip", bindIp)
                .put("port", preferredPort)
                .put("ftp_port", DEFAULT_FTP_PORT)
                .put("username", username)
                .put("password", password)
                .put("require_auth", false)
                .put("buffer_size_bytes", bufferMb * 1024 * 1024)
                .put("session_ttl_secs", SESSION_TTL_SECS)
                .put("share_kind", shareKind)
                .put("root_label", rootLabel)
                .put("files", filesArr)
            if (rootPath.isNotBlank()) cfgObj.put("root_path", rootPath)
            if (treeUri.isNotBlank()) cfgObj.put("tree_uri", treeUri)
            val cfg = cfgObj.toString()

            val boundPort = try {
                val p = PcDirectBridge.startDirectServer(cfg)
                if (p <= 0) {
                    // Retry ephemeral ports if default ports are occupied
                    val cfgRetry = JSONObject(cfg).put("port", 0).put("ftp_port", 0).toString()
                    PcDirectBridge.startDirectServer(cfgRetry)
                } else {
                    p
                }
            } catch (e: UnsatisfiedLinkError) {
                _state.value = _state.value.copy(error = "Native engine error: ${e.message}")
                stopAll(userCancelled = false)
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return@execute
            }

            if (boundPort <= 0) {
                val msg = try {
                    PcDirectBridge.getDirectLastError().ifBlank { "Could not start PC Direct Transfer server." }
                } catch (_: Throwable) {
                    "Could not start PC Direct Transfer server."
                }
                _state.value = _state.value.copy(running = false, error = msg)
                stopAll(userCancelled = false)
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
                return@execute
            }

            val boundFtpPort = try {
                JSONObject(PcDirectBridge.getDirectStatusJson()).optInt("ftp_port", 0)
            } catch (_: Throwable) {
                0
            }

            _state.value = _state.value.copy(
                running = true,
                shareKind = shareKind,
                rootLabel = rootLabel,
                bindIp = bindIp,
                port = boundPort,
                ftpPort = boundFtpPort,
                totalBytes = totalBytes,
                error = null
            )
            val scopeTitle = when (shareKind) {
                "storage" -> "Sharing Storage to Windows"
                "folder" -> "Sharing Folder to Windows"
                else -> "Waiting for Windows PC"
            }
            val displayUrl = if (boundFtpPort > 0) "ftp://$bindIp:$boundFtpPort/" else "http://$bindIp:$boundPort/"
            updateNotification(scopeTitle, displayUrl)
            startPolling()
        }
    }

    private fun startPolling() {
        pollTask?.cancel(false)
        pollTask = scheduler.scheduleAtFixedRate({
            val rawHistory = try {
                PcDirectBridge.drainDirectHistoryJson()
            } catch (_: Throwable) {
                "[]"
            }
            if (rawHistory.length > 2) {
                FileServerService.enqueueHistoryJson(rawHistory)
            }

            val raw = try {
                PcDirectBridge.getDirectStatusJson()
            } catch (_: Throwable) {
                return@scheduleAtFixedRate
            }
            try {
                val o = JSONObject(raw)
                val cur = _state.value
                val running = o.optBoolean("running", false)
                val shareKind = o.optNonNullString("share_kind", cur.shareKind)
                val rootLabel = o.optNonNullString("root_label", cur.rootLabel)
                val ftpPort = o.optInt("ftp_port", cur.ftpPort)
                val expired = o.optBoolean("expired", false)
                val cancelled = o.optBoolean("cancelled", false)
                val completed = o.optBoolean("completed", false)
                val activeStreams = o.optInt("active_streams", 0)
                val curFileBytes = o.optLong("current_file_bytes", 0L)
                val curFileSize = o.optLong("current_file_size", 0L)
                val bytesDone = o.optLong("bytes_transferred", 0L)
                val totalBytes = o.optLong("total_bytes", cur.totalBytes)
                val speed = o.optDouble("speed_bps", 0.0)
                val avgSpeed = o.optDouble("avg_speed_bps", 0.0)
                val elapsed = o.optLong("elapsed_secs", 0L)
                val doneFiles = o.optInt("completed_files", 0)
                val totalFiles = o.optInt("total_files", cur.totalFiles)
                val clientIp = o.optNonNullString("active_client_ip", cur.activeClientIp)
                val activeFile = o.optNonNullString("active_file", cur.activeFile)
                val ttl = o.optLong("remaining_ttl_secs", 0L)
                val ftpConnected = o.optBoolean("ftp_connected", cur.ftpConnected)
                val ftpRemainingSecs = o.optLong("ftp_remaining_secs", cur.ftpRemainingSecs)
                if (activeMode == "hotspot" && cur.isWifiDirect) {
                    wifiDirectController?.checkConnectedClients { cnt -> p2pClientCount = cnt }
                }
                val wifiClient = if (activeMode == "hotspot") {
                    cur.wifiClientConnected ||
                        clientIp.isNotBlank() ||
                        ftpConnected ||
                        p2pClientCount > 0 ||
                        HotspotController.detectConnectedHotspotClients().isNotEmpty()
                } else {
                    true
                }
                val err = if (o.isNull("last_error")) {
                    cur.error?.takeIf { it.isNotBlank() && it != "null" }
                } else {
                    o.optString("last_error", "")
                        .takeIf { it.isNotBlank() && it != "null" }
                        ?: cur.error?.takeIf { it.isNotBlank() && it != "null" }
                }

                val next = cur.copy(
                    running = running,
                    shareKind = shareKind,
                    rootLabel = rootLabel,
                    ftpPort = ftpPort,
                    activeClientIp = clientIp,
                    activeFile = activeFile,
                    activeStreams = activeStreams,
                    currentFileBytes = curFileBytes,
                    currentFileSize = curFileSize,
                    bytesTransferred = bytesDone,
                    totalBytes = totalBytes,
                    speedBps = speed,
                    avgSpeedBps = avgSpeed,
                    elapsedSecs = elapsed,
                    completedFiles = doneFiles,
                    totalFiles = totalFiles,
                    remainingTtlSecs = ttl,
                    wifiClientConnected = wifiClient,
                    ftpConnected = ftpConnected,
                    ftpRemainingSecs = ftpRemainingSecs,
                    completed = completed,
                    expired = expired,
                    cancelled = cancelled,
                    error = err
                )
                _state.value = next

                if (expired || (!running && !completed && !cancelled)) {
                    stopAll(userCancelled = false)
                    stopForeground(STOP_FOREGROUND_REMOVE)
                    stopSelf()
                } else if (completed) {
                    val avgMbps = avgSpeed / (1024.0 * 1024.0)
                    updateNotification(
                        "Transfer Complete",
                        String.format(Locale.US, "%d file(s) • Avg %.1f MB/s", doneFiles, avgMbps)
                    )
                } else if (activeStreams > 0) {
                    val progNum = if (shareKind == "files") bytesDone else curFileBytes
                    val progDen = if (shareKind == "files") totalBytes else curFileSize
                    val pct = if (progDen > 0L) ((progNum * 100L) / progDen).coerceIn(0, 100) else 0
                    val mbps = speed / (1024.0 * 1024.0)
                    updateNotification(
                        "Sending to Windows PC ($pct%)",
                        String.format(Locale.US, "%.1f MB/s • %s", mbps, activeFile)
                    )
                } else if (ftpConnected && ftpRemainingSecs > 0L) {
                    val mm = ftpRemainingSecs / 60L
                    val ss = ftpRemainingSecs % 60L
                    if (cur.ftpRemainingSecs != ftpRemainingSecs || !cur.ftpConnected) {
                        updateNotification(
                            "PC Direct Connected (FTP)",
                            String.format(Locale.US, "Auto-stops in %02d:%02d", mm, ss)
                        )
                    }
                } else if (clientIp.isNotBlank() && cur.activeClientIp.isBlank()) {
                    // Hide address in persistent notification once Windows connects
                    updateNotification("PC Direct Connected", "File sharing active")
                }
            } catch (_: Exception) {
            }
        }, 400, 500, TimeUnit.MILLISECONDS)
    }

    private fun registerWifiMonitor() {
        val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onLost(network: Network) {
                if (activeMode == "wifi" && !HotspotController.isWifiConnected(applicationContext)) {
                    _state.value = _state.value.copy(
                        networkWarning = "Wi-Fi disconnected. Transfer paused or stopped until reconnected."
                    )
                    updateNotification("Wi-Fi Disconnected", "Reconnect or stop sharing")
                }
            }

            override fun onAvailable(network: Network) {
                val cur = _state.value
                if (cur.networkWarning != null) {
                    _state.value = cur.copy(networkWarning = null)
                }
            }
        }
        try {
            cm.registerDefaultNetworkCallback(cb)
            networkCallback = cb
        } catch (_: Throwable) {
        }
    }

    private fun unregisterWifiMonitor() {
        val cb = networkCallback ?: return
        networkCallback = null
        try {
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            cm?.unregisterNetworkCallback(cb)
        } catch (_: Throwable) {
        }
    }

    private fun acquireLocks() {
        try {
            val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (wakeLock == null) {
                wakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "xshare:pc_direct_wake")
            }
            wakeLock?.acquire(2 * 60 * 60 * 1000L) // Max 2 hours safety cap
        } catch (_: Throwable) {
        }
        try {
            val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            val lockMode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                WifiManager.WIFI_MODE_FULL_LOW_LATENCY
            } else {
                @Suppress("DEPRECATION")
                WifiManager.WIFI_MODE_FULL_HIGH_PERF
            }
            if (wifiLock == null) {
                wifiLock = wm?.createWifiLock(lockMode, "xshare:pc_direct_wifi")?.apply {
                    setReferenceCounted(false)
                }
            }
            wifiLock?.acquire()
        } catch (_: Throwable) {
        }
    }

    private fun releaseLocks() {
        try {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        } catch (_: Throwable) {
        }
        try {
            if (wifiLock?.isHeld == true) wifiLock?.release()
        } catch (_: Throwable) {
        }
    }

    private fun stopAll(userCancelled: Boolean) {
        pollTask?.cancel(false)
        pollTask = null
        unregisterWifiMonitor()
        try {
            val trailingHistory = PcDirectBridge.drainDirectHistoryJson()
            if (trailingHistory.length > 2) {
                FileServerService.enqueueHistoryJson(trailingHistory)
            }
        } catch (_: Throwable) {
        }
        try {
            PcDirectBridge.stopDirectServer()
        } catch (_: Throwable) {
        }
        wifiDirectController?.stopGroup()
        p2pClientCount = 0
        hotspotController?.stopHotspot()
        releaseLocks()
        val cur = _state.value
        // Clear session credentials and connected client state immediately when sharing ends!
        _state.value = cur.copy(
            running = false,
            hotspotPassword = "",
            sessionPassword = "",
            activeClientIp = "",
            activeStreams = 0,
            speedBps = 0.0,
            wifiClientConnected = false,
            ftpConnected = false,
            ftpRemainingSecs = 0L,
            isLocalOnlyHotspot = false,
            isWifiDirect = false,
            wifiDirectBand = "",
            cancelled = cur.cancelled || userCancelled,
            error = if (userCancelled) null else cur.error?.takeIf { it.isNotBlank() && it != "null" }
        )
    }

    private fun JSONObject.optNonNullString(key: String, fallback: String): String {
        if (isNull(key)) return fallback
        val v = optString(key, fallback)
        return if (v == "null") fallback else v
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        stopAll(userCancelled = true)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        stopAll(userCancelled = false)
        scheduler.shutdownNow()
        executor.shutdownNow()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val ch = NotificationChannel(
                CHANNEL_ID,
                "X-Share PC Direct Transfer",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Keeps PC Direct Transfer active while sending files to Windows Explorer"
            }
            getSystemService(NotificationManager::class.java)?.createNotificationChannel(ch)
        }
    }

    private fun updateNotification(title: String, body: String) {
        getSystemService(NotificationManager::class.java)?.notify(NOTIFICATION_ID, buildNotification(title, body))
    }

    private fun buildNotification(title: String, body: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, PcDirectService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val largeIcon = BitmapFactory.decodeResource(resources, R.drawable.xshare_logo)
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_xshare)
            .setLargeIcon(largeIcon)
            .setContentTitle(title)
            .setContentText(body)
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop Sharing", stopIntent)
            .build()
    }
}
