package app.beamdrop

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat

class MainActivity : AppCompatActivity() {
    private lateinit var webView: WebView
    private lateinit var hotspotPromptBar: LinearLayout
    private lateinit var hotspotActiveStrip: LinearLayout
    private lateinit var hotspotBanner: TextView
    private lateinit var hotspotCredsText: TextView
    private lateinit var hotspotHelper: HotspotHelper
    private var filePathCallback: ValueCallback<Array<Uri>>? = null
    private var lastHotspotState: Boolean? = null

    private val handler = Handler(Looper.getMainLooper())
    private val hotspotMonitor = object : Runnable {
        override fun run() {
            updateHotspotUi()
            handler.postDelayed(this, 2000)
        }
    }

    private val fileChooserLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val cb = filePathCallback ?: return@registerForActivityResult
        val uris = WebChromeClient.FileChooserParams.parseResult(result.resultCode, result.data)
        cb.onReceiveValue(uris)
        filePathCallback = null
    }

    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        startOfflineHotspot()
    }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)

        hotspotHelper = HotspotHelper(this)
        hotspotPromptBar = findViewById(R.id.hotspot_prompt_bar)
        hotspotActiveStrip = findViewById(R.id.hotspot_active_strip)
        hotspotBanner = findViewById(R.id.hotspot_banner)
        hotspotCredsText = findViewById(R.id.hotspot_creds_text)
        webView = findViewById(R.id.webview)

        findViewById<Button>(R.id.btn_start_hotspot).setOnClickListener {
            ensureHotspotPermissionsAndStart()
        }
        findViewById<Button>(R.id.btn_hotspot_settings).setOnClickListener {
            hotspotHelper.openHotspotSettings()
        }
        findViewById<Button>(R.id.btn_stop_hotspot).setOnClickListener {
            hotspotHelper.stopOfflineHotspot()
            updateHotspotUi()
        }

        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            allowContentAccess = true
        }
        webView.webViewClient = WebViewClient()
        webView.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                view: WebView?,
                callback: ValueCallback<Array<Uri>>?,
                params: FileChooserParams?,
            ): Boolean {
                filePathCallback?.onReceiveValue(null)
                filePathCallback = callback
                val intent = params?.createIntent() ?: Intent(Intent.ACTION_GET_CONTENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "*/*"
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                }
                fileChooserLauncher.launch(intent)
                return true
            }
        }

        val serviceIntent = Intent(this, BeamDropService::class.java)
        ContextCompat.startForegroundService(this, serviceIntent)

        // Immediately reflect current hotspot state before first paint.
        updateHotspotUi()
        webView.postDelayed({ webView.loadUrl("http://127.0.0.1:45891/") }, 700)
    }

    override fun onResume() {
        super.onResume()
        updateHotspotUi()
        handler.removeCallbacks(hotspotMonitor)
        handler.postDelayed(hotspotMonitor, 2000)
    }

    override fun onPause() {
        handler.removeCallbacks(hotspotMonitor)
        super.onPause()
    }

    private fun updateHotspotUi() {
        val localActive = hotspotHelper.isLocalHotspotActive()
        val systemActive = hotspotHelper.isSystemHotspotActive()
        val anyActive = localActive || systemActive

        if (localActive) {
            // Collapse the big prompt bar; keep only a slim strip showing the generated SSID & password.
            hotspotPromptBar.visibility = View.GONE
            hotspotActiveStrip.visibility = View.VISIBLE
            val info = hotspotHelper.currentLocalHotspotInfo()
            hotspotCredsText.text = if (info != null) {
                "Hotspot ON · Wi-Fi: ${info.ssid} · Pass: ${info.passphrase}"
            } else {
                "Hotspot ON"
            }
        } else if (systemActive) {
            // System Mobile Hotspot is already ON — hide the entire hotspot prompt automatically!
            hotspotPromptBar.visibility = View.GONE
            hotspotActiveStrip.visibility = View.GONE
        } else {
            hotspotPromptBar.visibility = View.VISIBLE
            hotspotActiveStrip.visibility = View.GONE
        }

        if (lastHotspotState != null && lastHotspotState != anyActive) {
            // Refresh WebView status immediately when hotspot toggles ON/OFF so QR updates.
            webView.reload()
        }
        lastHotspotState = anyActive
    }

    private fun ensureHotspotPermissionsAndStart() {
        val needed = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (checkSelfPermission(Manifest.permission.NEARBY_WIFI_DEVICES) != PackageManager.PERMISSION_GRANTED) {
                needed += Manifest.permission.NEARBY_WIFI_DEVICES
            }
            if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
                needed += Manifest.permission.POST_NOTIFICATIONS
            }
        } else {
            if (checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
                needed += Manifest.permission.ACCESS_FINE_LOCATION
            }
        }
        if (needed.isEmpty()) {
            startOfflineHotspot()
        } else {
            permissionLauncher.launch(needed.toTypedArray())
        }
    }

    private fun startOfflineHotspot() {
        hotspotHelper.startOfflineHotspot(
            onStarted = {
                updateHotspotUi()
                webView.reload()
            },
            onStopped = {
                updateHotspotUi()
            },
            onError = { err ->
                hotspotPromptBar.visibility = View.VISIBLE
                hotspotActiveStrip.visibility = View.GONE
                hotspotBanner.text = err
            },
        )
    }

    override fun onDestroy() {
        handler.removeCallbacks(hotspotMonitor)
        hotspotHelper.stopOfflineHotspot()
        super.onDestroy()
    }
}
