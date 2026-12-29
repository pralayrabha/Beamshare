package app.beamshare.explorer

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.Settings
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.io.File
import java.util.concurrent.atomic.AtomicBoolean

private const val GITHUB_REPO_URL = "https://github.com/pralayrabha/Beamshare"

private enum class AppPage { SHARE, BROWSE, PRIVACY }

class MainActivity : ComponentActivity() {
    private var hasAllFilesAccessState by mutableStateOf(checkAllFilesAccess())

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            MaterialTheme(
                colorScheme = lightColorScheme(
                    primary = Color(0xFF2563EB),
                    secondary = Color(0xFF059669),
                    background = Color(0xFFF8FAFC),
                    surface = Color.White
                )
            ) {
                val serviceStatus by FileServerService.status.collectAsState()
                PhoneStreamRoot(
                    serviceStatus = serviceStatus,
                    hasAllFilesAccess = hasAllFilesAccessState,
                    onRequestAllFilesAccess = { openAllFilesAccessSettings() },
                    onStartServer = { pin, port ->
                        if (!checkAllFilesAccess()) {
                            openAllFilesAccessSettings()
                            Toast.makeText(this, "Grant All Files Access first", Toast.LENGTH_LONG).show()
                        } else {
                            val intent = Intent(this, FileServerService::class.java).apply {
                                action = FileServerService.ACTION_START
                                putExtra(FileServerService.EXTRA_PIN, pin)
                                putExtra(FileServerService.EXTRA_PORT, port)
                            }
                            ContextCompat.startForegroundService(this, intent)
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
        hasAllFilesAccessState = checkAllFilesAccess()
    }

    private fun checkAllFilesAccess(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            true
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun PhoneStreamRoot(
    serviceStatus: ServerStatus,
    hasAllFilesAccess: Boolean,
    onRequestAllFilesAccess: () -> Unit,
    onStartServer: (String, Int) -> Unit,
    onStopServer: () -> Unit
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val drawerState = rememberDrawerState(DrawerValue.Closed)
    var currentPage by remember { mutableStateOf(AppPage.SHARE) }

    ModalNavigationDrawer(
        drawerState = drawerState,
        drawerContent = {
            ModalDrawerSheet(modifier = Modifier.width(280.dp)) {
                Spacer(Modifier.height(20.dp))
                Row(
                    modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(40.dp)
                            .background(Color(0xFF2563EB), RoundedCornerShape(12.dp)),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(Icons.Rounded.Wifi, contentDescription = null, tint = Color.White)
                    }
                    Column {
                        Text("PhoneStream", fontWeight = FontWeight.Bold, fontSize = 18.sp)
                        Text("Offline Explorer & Stream", fontSize = 12.sp, color = Color(0xFF64748B))
                    }
                }
                HorizontalDivider(modifier = Modifier.padding(vertical = 12.dp))

                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Share, contentDescription = null) },
                    label = { Text("Share This Phone") },
                    selected = currentPage == AppPage.SHARE,
                    onClick = {
                        currentPage = AppPage.SHARE
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.FolderOpen, contentDescription = null) },
                    label = { Text("Browse & Stream") },
                    selected = currentPage == AppPage.BROWSE,
                    onClick = {
                        currentPage = AppPage.BROWSE
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                HorizontalDivider(modifier = Modifier.padding(vertical = 12.dp))
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Shield, contentDescription = null) },
                    label = { Text("Privacy & Policy") },
                    selected = currentPage == AppPage.PRIVACY,
                    onClick = {
                        currentPage = AppPage.PRIVACY
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Feedback, contentDescription = null) },
                    label = { Text("Feedback (GitHub)") },
                    selected = false,
                    onClick = {
                        scope.launch { drawerState.close() }
                        openUrl(context, GITHUB_REPO_URL)
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
            }
        }
    ) {
        Scaffold(
            topBar = {
                TopAppBar(
                    navigationIcon = {
                        IconButton(onClick = { scope.launch { drawerState.open() } }) {
                            Icon(Icons.Rounded.Menu, contentDescription = "Open menu")
                        }
                    },
                    title = {
                        Text(
                            text = when (currentPage) {
                                AppPage.SHARE -> "PhoneStream"
                                AppPage.BROWSE -> "Browse & Stream"
                                AppPage.PRIVACY -> "Privacy & Policy"
                            },
                            fontWeight = FontWeight.Bold
                        )
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = Color(0xFFF8FAFC)
                    )
                )
            },
            containerColor = Color(0xFFF8FAFC)
        ) { innerPadding ->
            Box(modifier = Modifier.padding(innerPadding).fillMaxSize()) {
                when (currentPage) {
                    AppPage.SHARE -> SharePhoneScreen(
                        serviceStatus = serviceStatus,
                        hasAllFilesAccess = hasAllFilesAccess,
                        onRequestAllFilesAccess = onRequestAllFilesAccess,
                        onStartServer = onStartServer,
                        onStopServer = onStopServer
                    )
                    AppPage.BROWSE -> BrowseAndStreamScreen()
                    AppPage.PRIVACY -> PrivacyPolicyPage()
                }
            }
        }
    }
}

@Composable
private fun SharePhoneScreen(
    serviceStatus: ServerStatus,
    hasAllFilesAccess: Boolean,
    onRequestAllFilesAccess: () -> Unit,
    onStartServer: (String, Int) -> Unit,
    onStopServer: () -> Unit
) {
    val context = LocalContext.current
    var localIp by remember { mutableStateOf(NetworkUtils.getLocalIpv4()) }
    var pin by remember { mutableStateOf(serviceStatus.pin.ifEmpty { NetworkUtils.generatePin() }) }
    val port = 8080
    val running = serviceStatus.running
    val clientConnected = running && serviceStatus.clientConnected

    LaunchedEffect(serviceStatus.pin) {
        if (serviceStatus.pin.isNotEmpty()) pin = serviceStatus.pin
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        if (!hasAllFilesAccess) {
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFFEF3C7)),
                shape = RoundedCornerShape(20.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Rounded.FolderOpen, contentDescription = null, tint = Color(0xFF92400E))
                        Spacer(Modifier.width(8.dp))
                        Text("All Files Access Required", fontWeight = FontWeight.SemiBold, color = Color(0xFF92400E))
                    }
                    Text(
                        "Grant MANAGE_EXTERNAL_STORAGE so connected devices can see and stream files inside /storage/emulated/0 (otherwise folders appear empty).",
                        fontSize = 13.sp,
                        color = Color(0xFF78350F)
                    )
                    Button(onClick = onRequestAllFilesAccess, shape = RoundedCornerShape(999.dp)) {
                        Text("Open Settings")
                    }
                }
            }
        }

        serviceStatus.error?.let { errMsg ->
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFFEE2E2)),
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(errMsg, modifier = Modifier.padding(14.dp), fontSize = 13.sp, color = Color(0xFF991B1B))
            }
        }

        if (clientConnected) {
            // HIDE connection address & PIN completely once a device connects!
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFECFDF5)),
                shape = RoundedCornerShape(24.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(
                    modifier = Modifier.padding(28.dp).fillMaxWidth(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Box(
                        modifier = Modifier.size(56.dp).background(Color(0xFF10B981), CircleShape),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(Icons.Rounded.CheckCircle, contentDescription = null, tint = Color.White, modifier = Modifier.size(32.dp))
                    }
                    Text("Connected — File Sharing Active", fontWeight = FontWeight.Bold, fontSize = 18.sp, color = Color(0xFF065F46))
                    Text(
                        "Connection address and PIN are hidden while a device is connected.",
                        fontSize = 13.sp,
                        color = Color(0xFF047857)
                    )
                    Button(
                        onClick = onStopServer,
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                        shape = RoundedCornerShape(999.dp),
                        modifier = Modifier.fillMaxWidth().height(50.dp)
                    ) {
                        Icon(Icons.Rounded.Stop, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Stop Server", fontWeight = FontWeight.Bold)
                    }
                }
            }
        } else {
            Card(
                colors = CardDefaults.cardColors(containerColor = Color.White),
                shape = RoundedCornerShape(24.dp),
                elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(modifier = Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = if (running) "Waiting for Device…" else "Server Stopped",
                            fontWeight = FontWeight.Bold,
                            color = if (running) Color(0xFF059669) else Color(0xFF64748B)
                        )
                        IconButton(onClick = { localIp = NetworkUtils.getLocalIpv4() }) {
                            Icon(Icons.Rounded.Refresh, contentDescription = "Refresh IP")
                        }
                    }

                    InfoRow("LOCAL IP & PORT", "$localIp:$port") { copyText(context, "Address", "$localIp:$port") }
                    HorizontalDivider(color = Color(0xFFE2E8F0))
                    InfoRow("6-DIGIT PAIRING PIN", pin, large = true) { copyText(context, "PIN", pin) }
                    Text(
                        "mDNS: _phonestream._tcp.local. • Address and PIN hide automatically once a device connects.",
                        fontSize = 12.sp,
                        color = Color(0xFF64748B)
                    )
                }
            }

            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (!running) {
                    Button(
                        onClick = {
                            localIp = NetworkUtils.getLocalIpv4()
                            onStartServer(pin, port)
                        },
                        modifier = Modifier.weight(1f).height(52.dp),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.PlayArrow, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Start Server", fontWeight = FontWeight.Bold)
                    }
                    OutlinedButton(
                        onClick = { pin = NetworkUtils.generatePin() },
                        modifier = Modifier.height(52.dp),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Text("New PIN")
                    }
                } else {
                    Button(
                        onClick = onStopServer,
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                        modifier = Modifier.fillMaxWidth().height(52.dp),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.Stop, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Stop Server", fontWeight = FontWeight.Bold)
                    }
                }
            }
        }
    }
}

@Composable
private fun BrowseAndStreamScreen() {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()

    var discovered by remember { mutableStateOf<List<DiscoveredHost>>(emptyList()) }
    var host by remember { mutableStateOf("") }
    var portStr by remember { mutableStateOf("8080") }
    var pin by remember { mutableStateOf("") }
    var showPin by remember { mutableStateOf(false) }

    var connected by remember { mutableStateOf(false) }
    var connectedLabel by remember { mutableStateOf("") }
    var currentPath by remember { mutableStateOf("") }
    var entries by remember { mutableStateOf<List<RemoteEntry>>(emptyList()) }
    var busy by remember { mutableStateOf(false) }
    var errorMsg by remember { mutableStateOf<String?>(null) }

    var actionEntry by remember { mutableStateOf<RemoteEntry?>(null) }
    var confirmDelete by remember { mutableStateOf<RemoteEntry?>(null) }
    var moveCopyState by remember { mutableStateOf<Triple<Boolean, RemoteEntry, String>?>(null) }
    var pickerFolders by remember { mutableStateOf<List<RemoteEntry>>(emptyList()) }
    var pickerBusy by remember { mutableStateOf(false) }

    var progress by remember { mutableStateOf<TransferProgressState?>(null) }
    var activeCancel by remember { mutableStateOf<AtomicBoolean?>(null) }

    val portNum = portStr.toIntOrNull()?.coerceIn(1, 65535) ?: 8080

    DisposableEffect(connected) {
        if (!connected) {
            val stop = PhoneStreamClient.startDiscovery(context) { list ->
                discovered = list
            }
            onDispose { stop() }
        } else {
            onDispose {}
        }
    }

    fun loadDir(targetHost: String, targetPort: Int, targetPin: String, relPath: String, onOk: (() -> Unit)? = null) {
        busy = true
        errorMsg = null
        scope.launch {
            try {
                val list = withContext(Dispatchers.IO) {
                    PhoneStreamClient.listFiles(targetHost, targetPort, targetPin, relPath)
                }
                entries = list
                currentPath = relPath
                onOk?.invoke()
            } catch (e: Exception) {
                errorMsg = e.message ?: "Failed loading folder"
                if (!connected) connected = false
            } finally {
                busy = false
            }
        }
    }

    val uploadPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isEmpty()) return@rememberLauncherForActivityResult
        val flag = AtomicBoolean(false)
        activeCancel = flag
        progress = TransferProgressState(true, "${uris.size} file(s)", 1, uris.size, 0, 0, 0.0, null)
        scope.launch {
            try {
                val count = withContext(Dispatchers.IO) {
                    PhoneStreamClient.uploadWithProgress(context, host, portNum, pin, currentPath, uris, flag) { p ->
                        scope.launch(Dispatchers.Main) { progress = p }
                    }
                }
                Toast.makeText(context, "Uploaded $count file(s)", Toast.LENGTH_SHORT).show()
                loadDir(host, portNum, pin, currentPath)
            } catch (_: InterruptedException) {
                Toast.makeText(context, "Upload cancelled", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) {
                errorMsg = e.message ?: "Upload failed"
            } finally {
                activeCancel = null
                progress = null
            }
        }
    }

    fun startStreamOrDownload(entry: RemoteEntry, isStream: Boolean) {
        actionEntry = null
        val flag = AtomicBoolean(false)
        activeCancel = flag
        progress = TransferProgressState(false, entry.name, 1, 1, 0, entry.size, 0.0, null)
        val destDir = if (isStream) {
            File(context.cacheDir, "PhoneStreamCache")
        } else {
            File(context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: context.cacheDir, "PhoneStream")
        }
        scope.launch {
            try {
                val file = withContext(Dispatchers.IO) {
                    PhoneStreamClient.downloadWithProgress(host, portNum, pin, entry, destDir, flag) { p ->
                        scope.launch(Dispatchers.Main) { progress = p }
                    }
                }
                if (isStream) {
                    PhoneStreamClient.openFileInDefaultPlayer(context, file)
                } else {
                    Toast.makeText(context, "Saved: ${file.name}", Toast.LENGTH_SHORT).show()
                }
            } catch (_: InterruptedException) {
                Toast.makeText(context, "Cancelled", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) {
                errorMsg = e.message ?: "Download failed"
            } finally {
                activeCancel = null
                progress = null
            }
        }
    }

    fun loadPicker(path: String, excludePath: String) {
        pickerBusy = true
        scope.launch {
            try {
                val list = withContext(Dispatchers.IO) {
                    PhoneStreamClient.listFiles(host, portNum, pin, path)
                }
                pickerFolders = list.filter { it.isDir && it.path != excludePath }
            } catch (e: Exception) {
                errorMsg = e.message
            } finally {
                pickerBusy = false
            }
        }
    }

    if (!connected) {
        Column(
            modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Text("Connect to PC or Android", fontWeight = FontWeight.Bold, fontSize = 18.sp)
            Text("Browse, move, copy, upload, and stream media to your default player over Wi-Fi or hotspot.", fontSize = 13.sp, color = Color(0xFF64748B))

            if (discovered.isNotEmpty()) {
                Text("NEARBY DEVICES", fontSize = 11.sp, fontWeight = FontWeight.Bold, color = Color(0xFF64748B))
                discovered.forEach { d ->
                    Card(
                        colors = CardDefaults.cardColors(containerColor = if (host == d.host && portNum == d.port) Color(0xFFEFF6FF) else Color.White),
                        shape = RoundedCornerShape(16.dp),
                        modifier = Modifier.fillMaxWidth().clickable {
                            host = d.host
                            portStr = d.port.toString()
                            connectedLabel = d.name
                        }
                    ) {
                        Row(modifier = Modifier.padding(14.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Icon(Icons.Rounded.Devices, contentDescription = null, tint = Color(0xFF2563EB))
                            Column {
                                Text(d.name, fontWeight = FontWeight.Bold)
                                Text("${d.host}:${d.port}", fontSize = 12.sp, fontFamily = FontFamily.Monospace, color = Color(0xFF64748B))
                            }
                        }
                    }
                }
            } else {
                Text("Scanning for _phonestream._tcp.local. devices…", fontSize = 12.sp, color = Color(0xFF64748B))
            }

            OutlinedTextField(
                value = host,
                onValueChange = { host = it },
                label = { Text("Device IP Address") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth()
            )
            OutlinedTextField(
                value = portStr,
                onValueChange = { portStr = it },
                label = { Text("Port") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                modifier = Modifier.fillMaxWidth()
            )
            OutlinedTextField(
                value = pin,
                onValueChange = { pin = it },
                label = { Text("6-Digit PIN") },
                singleLine = true,
                visualTransformation = if (showPin) VisualTransformation.None else PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword),
                trailingIcon = {
                    IconButton(onClick = { showPin = !showPin }) {
                        Icon(if (showPin) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility, contentDescription = null)
                    }
                },
                modifier = Modifier.fillMaxWidth()
            )

            errorMsg?.let { Text(it, color = Color(0xFFDC2626), fontSize = 13.sp) }

            Button(
                enabled = !busy && host.isNotBlank() && pin.trim().length >= 4,
                onClick = {
                    val label = connectedLabel.ifBlank { "Remote Device" }
                    loadDir(host.trim(), portNum, pin.trim(), "") {
                        connectedLabel = label
                        connected = true
                    }
                },
                shape = RoundedCornerShape(999.dp),
                modifier = Modifier.fillMaxWidth().height(50.dp)
            ) {
                if (busy) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), color = Color.White, strokeWidth = 2.dp)
                    Spacer(Modifier.width(8.dp))
                }
                Text("Connect", fontWeight = FontWeight.Bold)
            }
        }
    } else {
        Column(modifier = Modifier.fillMaxSize().padding(horizontal = 16.dp, vertical = 10.dp)) {
            // Connected bar — NO IP, port, or PIN shown!
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column {
                    Text(connectedLabel, fontWeight = FontWeight.Bold, fontSize = 16.sp)
                    Text("● Connected", fontSize = 12.sp, color = Color(0xFF059669), fontWeight = FontWeight.SemiBold)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = { uploadPicker.launch(arrayOf("*/*")) }) {
                        Icon(Icons.Rounded.Upload, contentDescription = "Upload")
                    }
                    IconButton(onClick = { loadDir(host, portNum, pin, currentPath) }) {
                        Icon(Icons.Rounded.Refresh, contentDescription = "Refresh")
                    }
                    Button(
                        onClick = {
                            activeCancel?.set(true)
                            val h = host; val p = portNum; val k = pin
                            scope.launch(Dispatchers.IO) { PhoneStreamClient.disconnect(h, p, k) }
                            connected = false
                            entries = emptyList()
                            currentPath = ""
                            errorMsg = null
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                        shape = RoundedCornerShape(999.dp),
                        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 6.dp)
                    ) {
                        Text("Disconnect", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                    }
                }
            }

            // Breadcrumbs
            Row(
                modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                if (currentPath.isNotEmpty()) {
                    IconButton(onClick = {
                        val parent = currentPath.substringBeforeLast('/', "")
                        loadDir(host, portNum, pin, parent)
                    }) {
                        Icon(Icons.Rounded.ArrowUpward, contentDescription = "Up")
                    }
                }
                TextButton(onClick = { loadDir(host, portNum, pin, "") }) { Text("Root") }
                val parts = currentPath.split("/").filter { it.isNotEmpty() }
                parts.forEachIndexed { idx, part ->
                    Text("›", color = Color(0xFF94A3B8))
                    TextButton(onClick = { loadDir(host, portNum, pin, parts.take(idx + 1).joinToString("/")) }) {
                        Text(part)
                    }
                }
            }

            errorMsg?.let { Text(it, color = Color(0xFFDC2626), fontSize = 12.sp, modifier = Modifier.padding(bottom = 6.dp)) }

            if (busy && entries.isEmpty()) {
                Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator()
                }
            } else if (entries.isEmpty()) {
                Box(modifier = Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
                    Text("No files visible in this folder. If browsing an Android phone, ensure All Files Access is granted.", fontSize = 13.sp, color = Color(0xFF64748B))
                }
            } else {
                LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(entries, key = { it.path }) { entry ->
                        Card(
                            colors = CardDefaults.cardColors(containerColor = Color.White),
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.fillMaxWidth().clickable {
                                if (entry.isDir) {
                                    loadDir(host, portNum, pin, entry.path)
                                } else {
                                    actionEntry = entry
                                }
                            }
                        ) {
                            Row(
                                modifier = Modifier.padding(14.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp)
                            ) {
                                Icon(
                                    imageVector = if (entry.isDir) Icons.Rounded.Folder else Icons.Rounded.InsertDriveFile,
                                    contentDescription = null,
                                    tint = if (entry.isDir) Color(0xFFF59E0B) else Color(0xFF2563EB)
                                )
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(entry.name, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text(
                                        if (entry.isDir) "Folder" else formatSize(entry.size),
                                        fontSize = 12.sp,
                                        color = Color(0xFF64748B)
                                    )
                                }
                                TextButton(onClick = { actionEntry = entry }) { Text("Options") }
                            }
                        }
                    }
                }
            }
        }
    }

    // File Explorer-style Action Menu Dialog
    actionEntry?.let { item ->
        AlertDialog(
            onDismissRequest = { actionEntry = null },
            title = { Text(item.name, maxLines = 2, overflow = TextOverflow.Ellipsis, fontSize = 16.sp) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (!item.isDir) {
                        Button(onClick = { startStreamOrDownload(item, true) }, modifier = Modifier.fillMaxWidth()) {
                            Icon(Icons.Rounded.PlayArrow, contentDescription = null)
                            Spacer(Modifier.width(8.dp))
                            Text("Stream (Default Player)")
                        }
                        OutlinedButton(onClick = { startStreamOrDownload(item, false) }, modifier = Modifier.fillMaxWidth()) {
                            Icon(Icons.Rounded.Download, contentDescription = null)
                            Spacer(Modifier.width(8.dp))
                            Text("Download Copy")
                        }
                    }
                    OutlinedButton(
                        onClick = {
                            actionEntry = null
                            moveCopyState = Triple(true, item, currentPath)
                            loadPicker(currentPath, item.path)
                        },
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Icon(Icons.Rounded.DriveFileMove, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Move to…")
                    }
                    OutlinedButton(
                        onClick = {
                            actionEntry = null
                            moveCopyState = Triple(false, item, currentPath)
                            loadPicker(currentPath, item.path)
                        },
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Icon(Icons.Rounded.ContentCopy, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Copy to…")
                    }
                    OutlinedButton(
                        onClick = {
                            actionEntry = null
                            confirmDelete = item
                        },
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = Color(0xFFDC2626)),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Icon(Icons.Rounded.Delete, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Remove")
                    }
                }
            },
            confirmButton = { TextButton(onClick = { actionEntry = null }) { Text("Close") } }
        )
    }

    // Move / Copy Folder Picker Dialog
    moveCopyState?.let { (isMove, item, destPath) ->
        AlertDialog(
            onDismissRequest = { moveCopyState = null },
            title = { Text("${if (isMove) "Move" else "Copy"} '${item.name}'", maxLines = 1, overflow = TextOverflow.Ellipsis) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Row(modifier = Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
                        TextButton(onClick = {
                            moveCopyState = Triple(isMove, item, "")
                            loadPicker("", item.path)
                        }) { Text("Root") }
                        val parts = destPath.split("/").filter { it.isNotEmpty() }
                        parts.forEachIndexed { idx, part ->
                            Text("›")
                            TextButton(onClick = {
                                val next = parts.take(idx + 1).joinToString("/")
                                moveCopyState = Triple(isMove, item, next)
                                loadPicker(next, item.path)
                            }) { Text(part) }
                        }
                    }
                    if (pickerBusy) {
                        Box(modifier = Modifier.fillMaxWidth().height(100.dp), contentAlignment = Alignment.Center) {
                            CircularProgressIndicator()
                        }
                    } else if (pickerFolders.isEmpty()) {
                        Text("No subfolders here.", fontSize = 13.sp, color = Color(0xFF64748B))
                    } else {
                        Column(modifier = Modifier.heightIn(max = 200.dp).verticalScroll(rememberScrollState())) {
                            pickerFolders.forEach { folder ->
                                Row(
                                    modifier = Modifier.fillMaxWidth().clickable {
                                        moveCopyState = Triple(isMove, item, folder.path)
                                        loadPicker(folder.path, item.path)
                                    }.padding(vertical = 8.dp, horizontal = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                                ) {
                                    Icon(Icons.Rounded.Folder, contentDescription = null, tint = Color(0xFFF59E0B))
                                    Text(folder.name)
                                }
                            }
                        }
                    }
                }
            },
            confirmButton = {
                Button(onClick = {
                    moveCopyState = null
                    scope.launch {
                        try {
                            withContext(Dispatchers.IO) {
                                PhoneStreamClient.moveOrCopy(host, portNum, pin, item.path, destPath, isMove)
                            }
                            Toast.makeText(context, if (isMove) "Moved" else "Copied", Toast.LENGTH_SHORT).show()
                            loadDir(host, portNum, pin, currentPath)
                        } catch (e: Exception) {
                            errorMsg = e.message
                        }
                    }
                }) {
                    Text(if (isMove) "Move Here" else "Copy Here")
                }
            },
            dismissButton = { TextButton(onClick = { moveCopyState = null }) { Text("Cancel") } }
        )
    }

    // Delete Confirmation Dialog
    confirmDelete?.let { item ->
        AlertDialog(
            onDismissRequest = { confirmDelete = null },
            title = { Text("Remove Item") },
            text = { Text("Remove '${item.name}'?") },
            confirmButton = {
                Button(
                    colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                    onClick = {
                        confirmDelete = null
                        scope.launch {
                            try {
                                withContext(Dispatchers.IO) {
                                    PhoneStreamClient.deleteEntry(host, portNum, pin, item.path)
                                }
                                Toast.makeText(context, "Removed", Toast.LENGTH_SHORT).show()
                                loadDir(host, portNum, pin, currentPath)
                            } catch (e: Exception) {
                                errorMsg = e.message
                            }
                        }
                    }
                ) { Text("Remove") }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = null }) { Text("Cancel") } }
        )
    }

    // Circular Loading / Upload Progress Popup with Speed, ETA & Cancel (✕)
    progress?.let { p ->
        val frac = if (p.totalBytes > 0L) (p.bytes.toFloat() / p.totalBytes.toFloat()).coerceIn(0f, 1f) else null
        AlertDialog(
            onDismissRequest = {},
            title = {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        if (p.isUpload) "Uploading (${p.fileIndex}/${p.totalFiles})…" else "Loading media…",
                        fontSize = 16.sp,
                        fontWeight = FontWeight.Bold
                    )
                    IconButton(onClick = { activeCancel?.set(true) }) {
                        Icon(Icons.Rounded.Close, contentDescription = "Cancel", tint = Color(0xFFE11D48))
                    }
                }
            },
            text = {
                Column(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Text(p.fileName, fontSize = 13.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    if (frac != null) {
                        Box(contentAlignment = Alignment.Center) {
                            CircularProgressIndicator(progress = { frac }, modifier = Modifier.size(84.dp), strokeWidth = 7.dp)
                            Text("${(frac * 100).toInt()}%", fontWeight = FontWeight.Bold, fontFamily = FontFamily.Monospace)
                        }
                        LinearProgressIndicator(progress = { frac }, modifier = Modifier.fillMaxWidth())
                    } else {
                        CircularProgressIndicator(modifier = Modifier.size(72.dp), strokeWidth = 7.dp)
                    }
                    val speedStr = if (p.speedBps > 0.0) "${formatSize(p.speedBps.toLong())}/s" else "Starting…"
                    val etaStr = p.etaSecs?.let { s ->
                        if (s <= 0L) "Almost done" else if (s < 60L) "${s}s left" else "${s / 60}m ${s % 60}s left"
                    }.orEmpty()
                    Text(
                        "${formatSize(p.bytes)}${if (p.totalBytes > 0) " / ${formatSize(p.totalBytes)}" else ""}  •  $speedStr${if (etaStr.isNotEmpty()) "  •  $etaStr" else ""}",
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        color = Color(0xFF475569)
                    )
                }
            },
            confirmButton = {
                Button(
                    colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                    onClick = { activeCancel?.set(true) }
                ) {
                    Icon(Icons.Rounded.Close, contentDescription = null)
                    Spacer(Modifier.width(6.dp))
                    Text("Cancel")
                }
            }
        )
    }
}

@Composable
private fun PrivacyPolicyPage() {
    val context = LocalContext.current
    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Card(
            colors = CardDefaults.cardColors(containerColor = Color(0xFFECFDF5)),
            shape = RoundedCornerShape(20.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Text(
                "We do not collect any type of data. No analytics, tracking, crash logs, advertising IDs, or personal information are ever collected or uploaded.",
                modifier = Modifier.padding(16.dp),
                fontSize = 14.sp,
                fontWeight = FontWeight.Medium,
                color = Color(0xFF065F46)
            )
        }
        PolicySection("100% Offline Transfers", "All file transfers and media streams happen directly between your devices over local Wi-Fi or hotspot with no cloud servers.")
        PolicySection("Security & Consent", "Access uses a random 6-digit PIN and stream token over local HTTP. Connection address and PIN are hidden automatically once a device connects. Use only on trusted Wi-Fi or your personal hotspot.")
        PolicySection("Permissions Explained", "All Files Access is used solely to share your storage with your own paired devices. Local Wi-Fi/multicast is used for device discovery. Notifications show active server status.")
        PolicySection("Local Storage Only", "Cached media and downloaded files stay strictly on your device and can be deleted anytime. Uninstalling removes all app data.")
        PolicySection("External Links", "No ads or trackers are embedded. GitHub opens in your browser only when you tap Feedback or the button below.")
        Button(onClick = { openUrl(context, GITHUB_REPO_URL) }, shape = RoundedCornerShape(999.dp), modifier = Modifier.fillMaxWidth()) {
            Text("View Source & Feedback on GitHub")
        }
    }
}

@Composable
private fun PolicySection(title: String, body: String) {
    Card(colors = CardDefaults.cardColors(containerColor = Color.White), shape = RoundedCornerShape(18.dp), modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(title, fontWeight = FontWeight.Bold, fontSize = 14.sp)
            Text(body, fontSize = 13.sp, color = Color(0xFF475569))
        }
    }
}

@Composable
private fun InfoRow(label: String, value: String, large: Boolean = false, onCopy: () -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically
    ) {
        Column {
            Text(label, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, color = Color(0xFF64748B))
            Spacer(Modifier.height(2.dp))
            Text(
                text = value,
                fontSize = if (large) 28.sp else 17.sp,
                fontWeight = FontWeight.Bold,
                fontFamily = FontFamily.Monospace,
                color = if (large) Color(0xFF2563EB) else Color(0xFF0F172A)
            )
        }
        IconButton(onClick = onCopy) {
            Icon(Icons.Rounded.ContentCopy, contentDescription = "Copy $label", tint = Color(0xFF475569))
        }
    }
}

private fun formatSize(bytes: Long): String {
    if (bytes <= 0L) return "0 B"
    val units = arrayOf("B", "KB", "MB", "GB", "TB")
    var v = bytes.toDouble()
    var i = 0
    while (v >= 1024.0 && i < units.size - 1) {
        v /= 1024.0
        i++
    }
    return if (i == 0) "$bytes B" else String.format("%.1f %s", v, units[i])
}

private fun copyText(context: Context, label: String, text: String) {
    val cb = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    cb.setPrimaryClip(ClipData.newPlainText(label, text))
    Toast.makeText(context, "$label copied", Toast.LENGTH_SHORT).show()
}

private fun openUrl(context: Context, url: String) {
    try {
        context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
    } catch (_: Exception) {
        Toast.makeText(context, "No browser found to open $url", Toast.LENGTH_SHORT).show()
    }
}
