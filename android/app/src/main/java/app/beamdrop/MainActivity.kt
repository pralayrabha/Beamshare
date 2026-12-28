package app.beamdrop

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat

class MainActivity : AppCompatActivity() {
    private lateinit var webView: WebView
    private lateinit var hotspotBanner: TextView
    private lateinit var hotspotHelper: HotspotHelper
    private var filePathCallback: ValueCallback<Array<Uri>>? = null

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
        hotspotBanner = findViewById(R.id.hotspot_banner)
        webView = findViewById(R.id.webview)

        findViewById<Button>(R.id.btn_start_hotspot).setOnClickListener {
            ensureHotspotPermissionsAndStart()
        }
        findViewById<Button>(R.id.btn_hotspot_settings).setOnClickListener {
            hotspotHelper.openHotspotSettings()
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

        // Load embedded Rust web UI from loopback once server starts binding.
        webView.postDelayed({ webView.loadUrl("http://127.0.0.1:45891/") }, 700)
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
            onStarted = { info ->
                hotspotBanner.text = "Hotspot ON · Wi-Fi: ${info.ssid} · Pass: ${info.passphrase}"
                webView.reload()
            },
            onError = { err ->
                hotspotBanner.text = err
            },
        )
    }

    override fun onDestroy() {
        hotspotHelper.stopOfflineHotspot()
        super.onDestroy()
    }
}
