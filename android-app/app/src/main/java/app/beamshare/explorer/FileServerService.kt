package app.beamshare.explorer

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.os.IBinder
import androidx.core.app.NotificationCompat
import java.util.concurrent.Executors

/**
 * Foreground Service keeping the Rust Tokio/Axum HTTP + mDNS file explorer alive reliably.
 */
class FileServerService : Service() {
    companion object {
        const val CHANNEL_ID = "rustphonelink_server"
        const val NOTIFICATION_ID = 4780
        const val ACTION_START = "app.beamshare.explorer.START"
        const val ACTION_STOP = "app.beamshare.explorer.STOP"
        const val EXTRA_PIN = "pin"
        const val EXTRA_PORT = "port"

        @Volatile
        var isRunning: Boolean = false
            private set

        @Volatile
        var activePin: String = ""
            private set

        @Volatile
        var activePort: Int = 8080
            private set
    }

    private val executor = Executors.newSingleThreadExecutor()
    private var multicastLock: WifiManager.MulticastLock? = null

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopRustServer()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }

        val pin = intent?.getStringExtra(EXTRA_PIN) ?: NetworkUtils.generatePin()
        val port = intent?.getIntExtra(EXTRA_PORT, 8080) ?: 8080
        activePin = pin
        activePort = port

        val ip = NetworkUtils.getLocalIpv4()
        startForeground(NOTIFICATION_ID, buildNotification(ip, port, pin))

        acquireMulticastLock()
        val rootPath = Environment.getExternalStorageDirectory().absolutePath

        executor.execute {
            val ok = try {
                RustServerBridge.startServer(rootPath, pin, port)
            } catch (_: UnsatisfiedLinkError) {
                false
            }
            isRunning = ok
            if (!ok) {
                releaseMulticastLock()
                stopForeground(STOP_FOREGROUND_REMOVE)
                stopSelf()
            }
        }

        return START_STICKY
    }

    override fun onDestroy() {
        stopRustServer()
        executor.shutdownNow()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun stopRustServer() {
        isRunning = false
        try {
            RustServerBridge.stopServer()
        } catch (_: Throwable) {
            // Library may not have loaded yet.
        }
        releaseMulticastLock()
    }

    private fun acquireMulticastLock() {
        try {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            if (multicastLock == null) {
                multicastLock = wifi?.createMulticastLock("rustphonelink-mdns")?.apply {
                    setReferenceCounted(false)
                }
            }
            multicastLock?.acquire()
        } catch (_: Exception) {
            // Best-effort for mDNS multicast packets on Android.
        }
    }

    private fun releaseMulticastLock() {
        try {
            if (multicastLock?.isHeld == true) {
                multicastLock?.release()
            }
        } catch (_: Exception) {
        }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Wireless File Explorer",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Shows local IP, port, and pairing PIN while file sharing is active"
            }
            getSystemService(NotificationManager::class.java)?.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(ip: String, port: Int, pin: String): Notification {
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
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_sys_upload_done)
            .setContentTitle("Wireless File Explorer Running")
            .setContentText("$ip:$port  •  PIN: $pin")
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopIntent)
            .build()
    }
}
