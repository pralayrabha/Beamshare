package app.beamshare.explorer

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.Settings
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ContentCopy
import androidx.compose.material.icons.rounded.FolderOpen
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Wifi
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat

class MainActivity : ComponentActivity() {
    private val notificationPermLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {}

    private val hasStorageAccess = mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        refreshPermissions()
        requestNotificationPermissionIfNeeded()

        setContent {
            MaterialTheme(colorScheme = lightColorScheme(primary = Color(0xFF2563EB))) {
                ExplorerScreen(
                    hasAllFilesAccess = hasStorageAccess.value,
                    onRequestAllFilesAccess = { openAllFilesAccessSettings() },
                    onStartServer = { pin, port ->
                        val intent = Intent(this, FileServerService::class.java).apply {
                            action = FileServerService.ACTION_START
                            putExtra(FileServerService.EXTRA_PIN, pin)
                            putExtra(FileServerService.EXTRA_PORT, port)
                        }
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                            startForegroundService(intent)
                        } else {
                            startService(intent)
                        }
                    },
                    onStopServer = {
                        val intent = Intent(this, FileServerService::class.java).apply {
                            action = FileServerService.ACTION_STOP
                        }
                        startService(intent)
                    }
                )
            }
        }
    }

    override fun onResume() {
        super.onResume()
        refreshPermissions()
    }

    private fun refreshPermissions() {
        hasStorageAccess.value = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.WRITE_EXTERNAL_STORAGE
            ) == PackageManager.PERMISSION_GRANTED
        }
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (ContextCompat.checkSelfPermission(
                    this,
                    Manifest.permission.POST_NOTIFICATIONS
                ) != PackageManager.PERMISSION_GRANTED
            ) {
                notificationPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }

    private fun openAllFilesAccessSettings() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION).apply {
                    data = Uri.parse("package:$packageName")
                }
                startActivity(intent)
            } catch (_: Exception) {
                startActivity(Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION))
            }
        }
    }
}

@Composable
private fun ExplorerScreen(
    hasAllFilesAccess: Boolean,
    onRequestAllFilesAccess: () -> Unit,
    onStartServer: (String, Int) -> Unit,
    onStopServer: () -> Unit
) {
    val context = LocalContext.current
    val serviceStatus by FileServerService.status.collectAsState()
    var localIp by remember { mutableStateOf(NetworkUtils.getLocalIpv4()) }
    var pin by remember {
        mutableStateOf(
            if (serviceStatus.pin.isNotEmpty()) serviceStatus.pin
            else NetworkUtils.generatePin()
        )
    }
    LaunchedEffect(serviceStatus.pin) {
        if (serviceStatus.pin.isNotEmpty()) {
            pin = serviceStatus.pin
        }
    }
    val running = serviceStatus.running
    val port = serviceStatus.port

    Surface(
        modifier = Modifier.fillMaxSize(),
        color = Color(0xFFF8FAFC)
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 20.dp, vertical = 28.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)
        ) {
            // Header
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Box(
                    modifier = Modifier
                        .size(46.dp)
                        .clip(RoundedCornerShape(14.dp))
                        .background(Color(0xFF2563EB)),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        imageVector = Icons.Rounded.Wifi,
                        contentDescription = null,
                        tint = Color.White
                    )
                }
                Column {
                    Text(
                        text = "Beamshare Explorer",
                        fontSize = 22.sp,
                        fontWeight = FontWeight.Bold,
                        color = Color(0xFF0F172A)
                    )
                    Text(
                        text = "Offline Android → Windows file explorer",
                        fontSize = 13.sp,
                        color = Color(0xFF64748B)
                    )
                }
            }

            // All Files Access Permission Card
            if (!hasAllFilesAccess) {
                Card(
                    colors = CardDefaults.cardColors(containerColor = Color(0xFFFEF3C7)),
                    shape = RoundedCornerShape(20.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(
                        modifier = Modifier.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp)
                    ) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Icon(
                                Icons.Rounded.FolderOpen,
                                contentDescription = null,
                                tint = Color(0xFF92400E)
                            )
                            Spacer(Modifier.width(8.dp))
                            Text(
                                "All Files Access Required",
                                fontWeight = FontWeight.SemiBold,
                                color = Color(0xFF92400E)
                            )
                        }
                        Text(
                            "Grant MANAGE_EXTERNAL_STORAGE so Windows can browse, stream, upload, and delete files in /storage/emulated/0.",
                            fontSize = 13.sp,
                            color = Color(0xFF78350F)
                        )
                        Button(
                            onClick = onRequestAllFilesAccess,
                            shape = RoundedCornerShape(999.dp)
                        ) {
                            Text("Open Settings")
                        }
                    }
                }
            }

            // Server startup error banner
            serviceStatus.error?.let { errMsg ->
                Card(
                    colors = CardDefaults.cardColors(containerColor = Color(0xFFFEE2E2)),
                    shape = RoundedCornerShape(16.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Text(
                        text = errMsg,
                        modifier = Modifier.padding(14.dp),
                        fontSize = 13.sp,
                        color = Color(0xFF991B1B)
                    )
                }
            }

            // Connection Details Card
            Card(
                colors = CardDefaults.cardColors(containerColor = Color.White),
                shape = RoundedCornerShape(24.dp),
                elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(
                    modifier = Modifier.padding(20.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = if (running) "Server Running" else "Server Stopped",
                            fontWeight = FontWeight.Bold,
                            color = if (running) Color(0xFF059669) else Color(0xFF64748B)
                        )
                        IconButton(onClick = { localIp = NetworkUtils.getLocalIpv4() }) {
                            Icon(Icons.Rounded.Refresh, contentDescription = "Refresh IP")
                        }
                    }

                    InfoRow(
                        label = "LOCAL IP & PORT",
                        value = "$localIp:$port",
                        onCopy = { copyToClipboard(context, "Address", "$localIp:$port") }
                    )
                    HorizontalDivider(color = Color(0xFFE2E8F0))
                    InfoRow(
                        label = "6-DIGIT PAIRING PIN",
                        value = pin,
                        large = true,
                        onCopy = { copyToClipboard(context, "PIN", pin) }
                    )
                    Text(
                        text = "mDNS service: _rustphonelink._tcp.local. • Connect over the same Wi-Fi or mobile hotspot (no internet required).",
                        fontSize = 12.sp,
                        color = Color(0xFF64748B)
                    )
                }
            }

            // Controls
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Button(
                    onClick = {
                        localIp = NetworkUtils.getLocalIpv4()
                        if (running) {
                            onStopServer()
                        } else {
                            onStartServer(pin, port)
                        }
                    },
                    enabled = hasAllFilesAccess || running,
                    shape = RoundedCornerShape(999.dp),
                    modifier = Modifier
                        .weight(1f)
                        .height(52.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = if (running) Color(0xFFDC2626) else Color(0xFF2563EB)
                    )
                ) {
                    Text(
                        text = if (running) "Stop Server" else "Start Server",
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold
                    )
                }

                OutlinedButton(
                    onClick = {
                        val nextPin = NetworkUtils.generatePin()
                        pin = nextPin
                        if (running) {
                            onStartServer(nextPin, port)
                        }
                    },
                    shape = RoundedCornerShape(999.dp),
                    modifier = Modifier.height(52.dp)
                ) {
                    Text("New PIN")
                }
            }
        }
    }
}

@Composable
private fun InfoRow(label: String, value: String, large: Boolean = false, onCopy: () -> Unit) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable { onCopy() },
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column {
            Text(
                text = label,
                fontSize = 11.sp,
                fontWeight = FontWeight.SemiBold,
                color = Color(0xFF64748B)
            )
            Text(
                text = value,
                fontSize = if (large) 32.sp else 20.sp,
                fontFamily = FontFamily.Monospace,
                fontWeight = FontWeight.Bold,
                color = Color(0xFF0F172A)
            )
        }
        Icon(
            imageVector = Icons.Rounded.ContentCopy,
            contentDescription = "Copy $label",
            tint = Color(0xFF64748B)
        )
    }
}

private fun copyToClipboard(context: Context, label: String, text: String) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
    cm?.setPrimaryClip(ClipData.newPlainText(label, text))
    Toast.makeText(context, "$label copied", Toast.LENGTH_SHORT).show()
}
