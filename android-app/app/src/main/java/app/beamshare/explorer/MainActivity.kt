package app.beamshare.explorer

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import android.widget.MediaController
import android.widget.Toast
import android.widget.VideoView
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.pow
import kotlin.math.sin
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

private const val GITHUB_REPO_URL = "https://github.com/pralayrabha/Beamshare"
private const val HISTORY_PREFS = "phonestream_history_prefs"
private const val HISTORY_KEY = "phonestream_history_v1"
private const val SETTINGS_PREFS = "phonestream_settings_prefs"
private const val KEY_DOWNLOAD_DIR = "download_dir_or_uri"
private const val KEY_SHARE_ROOT = "share_root_path"
private const val KEY_THEME_MODE = "theme_mode"
private const val MAX_HISTORY = 300

private enum class AppPage { HOME, SHARE, BROWSE, PC_DIRECT, HISTORY, SETTINGS, PRIVACY }

private fun loadDownloadDirSetting(ctx: Context): String =
    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).getString(KEY_DOWNLOAD_DIR, "").orEmpty()

private fun saveDownloadDirSetting(ctx: Context, value: String) {
    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).edit().putString(KEY_DOWNLOAD_DIR, value).apply()
}

private fun loadShareRootSetting(ctx: Context): String =
    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).getString(KEY_SHARE_ROOT, "").orEmpty()

private fun saveShareRootSetting(ctx: Context, value: String) {
    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).edit().putString(KEY_SHARE_ROOT, value).apply()
}

private fun loadThemeMode(ctx: Context): String =
    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).getString(KEY_THEME_MODE, "system").orEmpty()
        .ifBlank { "system" }

private fun saveThemeMode(ctx: Context, value: String) {
    ctx.getSharedPreferences(SETTINGS_PREFS, Context.MODE_PRIVATE).edit().putString(KEY_THEME_MODE, value).apply()
}

private data class HistoryEntry(
    val action: String, // "live" | "stream" | "download" | "upload" | "move" | "copy"
    val fileName: String,
    val peerName: String,
    val size: Long,
    val detail: String,
    val tsMs: Long
)

private fun loadHistory(ctx: Context): List<HistoryEntry> {
    return try {
        val raw = ctx.getSharedPreferences(HISTORY_PREFS, Context.MODE_PRIVATE)
            .getString(HISTORY_KEY, null) ?: return emptyList()
        val arr = JSONArray(raw)
        val out = ArrayList<HistoryEntry>(arr.length())
        for (i in 0 until arr.length()) {
            val o = arr.getJSONObject(i)
            out.add(
                HistoryEntry(
                    action = o.optString("action", "live"),
                    fileName = o.optString("file_name"),
                    peerName = o.optString("peer_name", "Remote Device"),
                    size = o.optLong("size", 0L),
                    detail = o.optString("detail"),
                    tsMs = o.optLong("ts_ms", 0L)
                )
            )
        }
        out
    } catch (_: Exception) {
        emptyList()
    }
}

private fun saveHistory(ctx: Context, items: List<HistoryEntry>) {
    try {
        val arr = JSONArray()
        items.take(MAX_HISTORY).forEach { e ->
            arr.put(
                JSONObject()
                    .put("action", e.action)
                    .put("file_name", e.fileName)
                    .put("peer_name", e.peerName)
                    .put("size", e.size)
                    .put("detail", e.detail)
                    .put("ts_ms", e.tsMs)
            )
        }
        ctx.getSharedPreferences(HISTORY_PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(HISTORY_KEY, arr.toString())
            .apply()
    } catch (_: Exception) {
    }
}

private data class FileVisual(
    val icon: ImageVector,
    val badge: String,
    val bg: Color,
    val fg: Color,
    val isImage: Boolean = false
)

private fun fileExt(name: String): String = name.substringAfterLast('.', "").lowercase()

private fun classifyEntry(entry: RemoteEntry): FileVisual {
    if (entry.isDir) {
        return FileVisual(Icons.Rounded.Folder, "FOLDER", Color(0xFFFEF3C7), Color(0xFFD97706))
    }
    val ext = fileExt(entry.name)
    val badge = if (ext.isEmpty()) "FILE" else ext.uppercase().take(6)
    return when (ext) {
        "mp4", "mkv", "webm", "mov", "avi", "m4v", "3gp" ->
            FileVisual(Icons.Rounded.Movie, badge, Color(0xFFEDE9FE), Color(0xFF7C3AED))
        "jpg", "jpeg", "png", "gif", "webp", "bmp" ->
            FileVisual(Icons.Rounded.Image, badge, Color(0xFFD1FAE5), Color(0xFF059669), isImage = true)
        "pdf" ->
            FileVisual(Icons.Rounded.PictureAsPdf, "PDF", Color(0xFFFFE4E6), Color(0xFFE11D48))
        "mp3", "wav", "ogg", "flac", "m4a", "aac", "opus" ->
            FileVisual(Icons.Rounded.AudioFile, badge, Color(0xFFFCE7F3), Color(0xFFDB2777))
        "zip", "rar", "7z", "tar", "gz", "bz2", "xz" ->
            FileVisual(Icons.Rounded.FolderZip, badge, Color(0xFFFFEDD5), Color(0xFFEA580C))
        "apk" ->
            FileVisual(Icons.Rounded.Android, "APK", Color(0xFFD1FAE5), Color(0xFF059669))
        "rs", "ts", "tsx", "js", "jsx", "py", "kt", "java", "c", "cpp", "go", "json", "toml", "yaml", "yml", "xml", "html", "css", "sh", "sql" ->
            FileVisual(Icons.Rounded.Code, badge, Color(0xFFE0E7FF), Color(0xFF4F46E5))
        "doc", "docx", "txt", "md", "rtf", "xls", "xlsx", "csv", "ppt", "pptx" ->
            FileVisual(Icons.Rounded.Description, badge, Color(0xFFE0F2FE), Color(0xFF0284C7))
        else ->
            FileVisual(Icons.Rounded.InsertDriveFile, badge, Color(0xFFF1F5F9), Color(0xFF475569))
    }
}

private fun deviceIcon(platform: String): ImageVector {
    val p = platform.lowercase()
    return if (p.contains("windows") || p.contains("linux") || p.contains("mac")) {
        Icons.Rounded.Laptop
    } else {
        Icons.Rounded.Smartphone
    }
}

private fun inferPlatformFromName(name: String, platform: String): String {
    val p = platform.lowercase()
    if (p.contains("windows") || p.contains("linux") || p.contains("mac") || p.contains("android")) {
        return p
    }
    val n = name.lowercase()
    return when {
        n.contains("desktop") || n.contains("win") || n.contains("laptop") || n.contains("-pc") || n.contains("ubuntu") || n.contains("linux") || n.contains("macbook") -> "windows"
        else -> "android"
    }
}

private fun actionMeta(action: String): Triple<String, String, Color> = when (action) {
    "live", "stream" -> Triple("Live", "from", Color(0xFFDC2626))
    "download" -> Triple("Downloaded", "from", Color(0xFF059669))
    "upload" -> Triple("Uploaded", "to", Color(0xFF0284C7))
    "move" -> Triple("Moved", "between", Color(0xFFCA8A04))
    "copy" -> Triple("Copied", "on", Color(0xFF4F46E5))
    else -> Triple("Action", "on", Color(0xFF64748B))
}

private fun ownDeviceName(): String = Build.MODEL?.takeIf { it.isNotBlank() } ?: "Android-Phone"

class MainActivity : ComponentActivity() {
    private var hasAllFilesAccessState by mutableStateOf(checkAllFilesAccess())

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            var themeMode by remember { mutableStateOf(loadThemeMode(this)) }
            val systemDark = isSystemInDarkTheme()
            val useDark = when (themeMode) {
                "dark" -> true
                "light" -> false
                else -> systemDark
            }
            val scheme = if (useDark) {
                darkColorScheme(
                    primary = Color(0xFF3B82F6),
                    secondary = Color(0xFF10B981),
                    background = Color(0xFF0B1120),
                    surface = Color(0xFF111827),
                    surfaceVariant = Color(0xFF1E293B),
                    onBackground = Color(0xFFF1F5F9),
                    onSurface = Color(0xFFF1F5F9),
                    onSurfaceVariant = Color(0xFF94A3B8)
                )
            } else {
                lightColorScheme(
                    primary = Color(0xFF2563EB),
                    secondary = Color(0xFF059669),
                    background = Color(0xFFF4F7FC),
                    surface = Color.White,
                    surfaceVariant = Color(0xFFF1F5F9),
                    onBackground = Color(0xFF0F172A),
                    onSurface = Color(0xFF0F172A),
                    onSurfaceVariant = Color(0xFF64748B)
                )
            }
            MaterialTheme(colorScheme = scheme) {
                val serviceStatus by FileServerService.status.collectAsState()
                PhoneStreamRoot(
                    serviceStatus = serviceStatus,
                    hasAllFilesAccess = hasAllFilesAccessState,
                    themeMode = themeMode,
                    onChangeTheme = { next ->
                        themeMode = next
                        saveThemeMode(this, next)
                    },
                    onRequestAllFilesAccess = { openAllFilesAccessSettings() },
                    onStartServer = { pin, port, rootPath, forceHotspot ->
                        if (!checkAllFilesAccess()) {
                            openAllFilesAccessSettings()
                            Toast.makeText(this, "Grant All Files Access first", Toast.LENGTH_LONG).show()
                        } else {
                            val autoHotspot = forceHotspot || (
                                !HotspotController.isWifiConnected(this) &&
                                    !HotspotController.isHotspotEnabled(this) &&
                                    HotspotController.hasHotspotPermission(this)
                                )
                            val intent = Intent(this, FileServerService::class.java).apply {
                                action = FileServerService.ACTION_START
                                putExtra(FileServerService.EXTRA_PIN, pin)
                                putExtra(FileServerService.EXTRA_PORT, port)
                                putExtra(FileServerService.EXTRA_ROOT_PATH, rootPath)
                                putExtra(FileServerService.EXTRA_START_HOTSPOT, autoHotspot)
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
    themeMode: String,
    onChangeTheme: (String) -> Unit,
    onRequestAllFilesAccess: () -> Unit,
    onStartServer: (String, Int, String, Boolean) -> Unit,
    onStopServer: () -> Unit
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val drawerState = rememberDrawerState(DrawerValue.Closed)
    var currentPage by remember { mutableStateOf(AppPage.HOME) }
    val pageHistory = remember { mutableStateListOf<AppPage>() }
    var pcDirectBackAction by remember { mutableStateOf<(() -> Boolean)?>(null) }
    var browseBackAction by remember { mutableStateOf<(() -> Boolean)?>(null) }
    var sectionShowTips by remember { mutableStateOf(false) }
    LaunchedEffect(currentPage) {
        sectionShowTips = false
    }
    val navigateTo: (AppPage) -> Unit = { target ->
        if (target != currentPage) {
            pageHistory.add(currentPage)
            currentPage = target
        }
    }
    val navigateBack: () -> Unit = {
        if (sectionShowTips) {
            sectionShowTips = false
        } else if (currentPage == AppPage.PC_DIRECT && pcDirectBackAction?.invoke() == true) {
            // Handled internally by PC Direct Transfer (step back instead of jumping to Home).
        } else if (currentPage == AppPage.BROWSE && browseBackAction?.invoke() == true) {
            // Handled internally by Stream Device (dismiss overlay, folder up, disconnect).
        } else {
            if (currentPage == AppPage.SHARE && !serviceStatus.clientConnected) {
                if (serviceStatus.running || serviceStatus.isWifiDirect || serviceStatus.isLocalOnlyHotspot) {
                    onStopServer()
                }
                BleTransport.stopHostAdvertising()
            }
            if (pageHistory.isNotEmpty()) {
                currentPage = pageHistory.removeAt(pageHistory.lastIndex)
            } else if (currentPage != AppPage.HOME) {
                currentPage = AppPage.HOME
            }
        }
    }
    BackHandler(enabled = drawerState.isOpen || currentPage != AppPage.HOME) {
        if (drawerState.isOpen) {
            scope.launch { drawerState.close() }
        } else {
            navigateBack()
        }
    }
    var history by remember { mutableStateOf(loadHistory(context)) }
    var downloadDirOrUri by remember { mutableStateOf(loadDownloadDirSetting(context)) }
    var shareRootPath by remember { mutableStateOf(loadShareRootSetting(context)) }
    val historyTick by FileServerService.historyTick.collectAsState()
    val pcDirectState by PcDirectService.state.collectAsState()

    val recordHistory: (String, String, String, Long, String) -> Unit = { action, fileName, peerName, size, detail ->
        val updated = (listOf(HistoryEntry(action, fileName, peerName, size, detail, System.currentTimeMillis())) + history)
            .take(MAX_HISTORY)
        history = updated
        saveHistory(context, updated)
    }

    LaunchedEffect(historyTick) {
        val batches = FileServerService.drainPendingHistoryJson()
        if (batches.isNotEmpty()) {
            val hostName = ownDeviceName()
            val added = ArrayList<HistoryEntry>()
            batches.forEach { raw ->
                try {
                    val arr = JSONArray(raw)
                    for (i in 0 until arr.length()) {
                        val o = arr.getJSONObject(i)
                        val clientName = o.optString("peer_name", "Remote Device")
                        added.add(
                            HistoryEntry(
                                action = o.optString("action", "live"),
                                fileName = o.optString("file_name"),
                                peerName = "$clientName → $hostName",
                                size = o.optLong("size", 0L),
                                detail = o.optString("detail"),
                                tsMs = o.optLong("ts_secs", 0L) * 1000L
                            )
                        )
                    }
                } catch (_: Exception) {
                }
            }
            if (added.isNotEmpty()) {
                val updated = (added.reversed() + history).take(MAX_HISTORY)
                history = updated
                saveHistory(context, updated)
            }
        }
    }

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
                    Image(
                        painter = painterResource(id = R.drawable.xshare_logo),
                        contentDescription = "X-Share logo",
                        contentScale = ContentScale.Crop,
                        modifier = Modifier
                            .size(42.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .border(1.dp, MaterialTheme.colorScheme.onSurface.copy(alpha = 0.12f), RoundedCornerShape(12.dp))
                    )
                    Column {
                        Text("X-Share", fontWeight = FontWeight.Bold, fontSize = 18.sp)
                        Text("Offline Explorer & Stream • v27.01.0", fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
                HorizontalDivider(modifier = Modifier.padding(vertical = 12.dp))

                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Home, contentDescription = null) },
                    label = { Text("Home") },
                    selected = currentPage == AppPage.HOME,
                    onClick = {
                        pageHistory.clear()
                        currentPage = AppPage.HOME
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.FolderOpen, contentDescription = null) },
                    label = { Text("Stream Device") },
                    selected = currentPage == AppPage.BROWSE,
                    onClick = {
                        navigateTo(AppPage.BROWSE)
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.SettingsInputAntenna, contentDescription = null) },
                    label = { Text("Share Device") },
                    selected = currentPage == AppPage.SHARE,
                    onClick = {
                        navigateTo(AppPage.SHARE)
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Computer, contentDescription = null) },
                    label = {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            Text("PC Direct Transfer")
                            if (pcDirectState.running) {
                                PulsingStatusDot(color = Color(0xFF10B981), active = true, size = 10.dp)
                            }
                        }
                    },
                    selected = currentPage == AppPage.PC_DIRECT,
                    onClick = {
                        navigateTo(AppPage.PC_DIRECT)
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.History, contentDescription = null) },
                    label = { Text("History (${history.size})") },
                    selected = currentPage == AppPage.HISTORY,
                    onClick = {
                        navigateTo(AppPage.HISTORY)
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Settings, contentDescription = null) },
                    label = { Text("Settings") },
                    selected = currentPage == AppPage.SETTINGS,
                    onClick = {
                        navigateTo(AppPage.SETTINGS)
                        scope.launch { drawerState.close() }
                    },
                    modifier = Modifier.padding(NavigationDrawerItemDefaults.ItemPadding)
                )
                HorizontalDivider(modifier = Modifier.padding(vertical = 10.dp))
                Text(
                    "THEME",
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(horizontal = 24.dp, vertical = 4.dp)
                )
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 16.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    listOf("system" to "System", "light" to "Light", "dark" to "Dark").forEach { (id, lbl) ->
                        val active = themeMode == id
                        FilterChip(
                            selected = active,
                            onClick = { onChangeTheme(id) },
                            label = { Text(lbl, fontSize = 11.sp, fontWeight = if (active) FontWeight.Bold else FontWeight.Medium, maxLines = 1) },
                            modifier = Modifier.weight(1f)
                        )
                    }
                }
                HorizontalDivider(modifier = Modifier.padding(vertical = 10.dp))
                NavigationDrawerItem(
                    icon = { Icon(Icons.Rounded.Shield, contentDescription = null) },
                    label = { Text("Privacy & Policy") },
                    selected = currentPage == AppPage.PRIVACY,
                    onClick = {
                        navigateTo(AppPage.PRIVACY)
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
                                AppPage.HOME -> "X-Share"
                                AppPage.SHARE -> "Share Device"
                                AppPage.BROWSE -> "Stream Device"
                                AppPage.PC_DIRECT -> "PC Direct Transfer"
                                AppPage.HISTORY -> "History"
                                AppPage.SETTINGS -> "Settings"
                                AppPage.PRIVACY -> "Privacy & Policy"
                            },
                            fontWeight = FontWeight.Bold
                        )
                    },
                    actions = {
                        if (currentPage == AppPage.HOME) {
                            TextButton(
                                onClick = { sectionShowTips = !sectionShowTips },
                                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp),
                                colors = ButtonDefaults.textButtonColors(
                                    containerColor = if (sectionShowTips) {
                                        Color(0xFF0284C7).copy(alpha = 0.16f)
                                    } else {
                                        Color.Transparent
                                    },
                                    contentColor = if (sectionShowTips) Color(0xFF0284C7) else MaterialTheme.colorScheme.onSurfaceVariant
                                ),
                                shape = RoundedCornerShape(999.dp)
                            ) {
                                Icon(Icons.Rounded.Info, contentDescription = "Tips", modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(5.dp))
                                Text("Tips", fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                            }
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = MaterialTheme.colorScheme.background,
                        titleContentColor = MaterialTheme.colorScheme.onBackground,
                        navigationIconContentColor = MaterialTheme.colorScheme.onBackground
                    )
                )
            },
            containerColor = MaterialTheme.colorScheme.background
        ) { innerPadding ->
            Column(modifier = Modifier.padding(innerPadding).fillMaxSize()) {
                if (currentPage != AppPage.HOME) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 12.dp, vertical = 2.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        TextButton(
                            onClick = navigateBack,
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp)
                        ) {
                            Icon(Icons.Rounded.ArrowBack, contentDescription = "Back", modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Back", fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
                        }
                        TextButton(
                            onClick = { sectionShowTips = !sectionShowTips },
                            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp),
                            colors = ButtonDefaults.textButtonColors(
                                containerColor = if (sectionShowTips) {
                                    Color(0xFF0284C7).copy(alpha = 0.16f)
                                } else {
                                    Color.Transparent
                                },
                                contentColor = if (sectionShowTips) Color(0xFF0284C7) else MaterialTheme.colorScheme.onSurfaceVariant
                            ),
                            shape = RoundedCornerShape(999.dp)
                        ) {
                            Icon(Icons.Rounded.Info, contentDescription = "Tips", modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(5.dp))
                            Text("Tips", fontWeight = FontWeight.SemiBold, fontSize = 13.sp)
                        }
                    }
                    HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f))
                }
                if (currentPage != AppPage.PC_DIRECT) {
                    AnimatedVisibility(visible = sectionShowTips) {
                        val (tipsTitle, tipsBullets) = sectionTipsFor(currentPage)
                        SectionTipsCard(title = tipsTitle, bullets = tipsBullets)
                    }
                }
                Box(modifier = Modifier.weight(1f).fillMaxWidth()) {
                when (currentPage) {
                    AppPage.HOME -> HomeScreen(
                        serviceStatus = serviceStatus,
                        recentHistory = history.take(10),
                        onOpenStream = { navigateTo(AppPage.BROWSE) },
                        onOpenShare = { navigateTo(AppPage.SHARE) },
                        onOpenHistory = { navigateTo(AppPage.HISTORY) }
                    )
                    AppPage.SHARE -> SharePhoneScreen(
                        serviceStatus = serviceStatus,
                        hasAllFilesAccess = hasAllFilesAccess,
                        shareRootPath = shareRootPath,
                        onUpdateShareRoot = { next ->
                            shareRootPath = next
                            saveShareRootSetting(context, next)
                        },
                        onRequestAllFilesAccess = onRequestAllFilesAccess,
                        onStartServer = onStartServer,
                        onStopServer = onStopServer
                    )
                    AppPage.BROWSE -> BrowseAndStreamScreen(
                        downloadDirOrUri = downloadDirOrUri,
                        hasAllFilesAccess = hasAllFilesAccess,
                        onRecordHistory = recordHistory,
                        onRegisterBackHandler = { browseBackAction = it }
                    )
                    AppPage.PC_DIRECT -> PcDirectTransferScreen(
                        hasAllFilesAccess = hasAllFilesAccess,
                        onRequestAllFilesAccess = onRequestAllFilesAccess,
                        showTips = sectionShowTips,
                        onRegisterBackHandler = { pcDirectBackAction = it }
                    )
                    AppPage.HISTORY -> HistoryScreen(
                        items = history,
                        onClear = {
                            history = emptyList()
                            saveHistory(context, emptyList())
                        }
                    )
                    AppPage.SETTINGS -> SettingsScreen(
                        downloadDirOrUri = downloadDirOrUri,
                        shareRootPath = shareRootPath,
                        serverRunning = serviceStatus.running,
                        onUpdateDownloadDir = { next ->
                            downloadDirOrUri = next
                            saveDownloadDirSetting(context, next)
                        },
                        onUpdateShareRoot = { next ->
                            shareRootPath = next
                            saveShareRootSetting(context, next)
                        }
                    )
                    AppPage.PRIVACY -> PrivacyPolicyPage()
                }
                }
            }
        }
    }
}

@Composable
internal fun rememberReduceMotion(): Boolean {
    val context = LocalContext.current
    return remember(context) {
        try {
            Settings.Global.getFloat(
                context.contentResolver,
                Settings.Global.ANIMATOR_DURATION_SCALE,
                1f
            ) == 0f
        } catch (_: Exception) {
            false
        }
    }
}

@Composable
internal fun PulsingStatusDot(color: Color, active: Boolean = true, size: Dp = 12.dp) {
    val reduce = rememberReduceMotion()
    val phase = if (active && !reduce) {
        val transition = rememberInfiniteTransition(label = "status_dot")
        transition.animateFloat(
            initialValue = 0f,
            targetValue = 1f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 1500, easing = LinearEasing),
                repeatMode = RepeatMode.Restart
            ),
            label = "dot_phase"
        ).value
    } else {
        0f
    }

    Canvas(modifier = Modifier.size(size)) {
        val center = Offset(this.size.width / 2f, this.size.height / 2f)
        val baseR = this.size.minDimension * 0.28f
        if (active && !reduce) {
            val ringR = baseR + phase * (this.size.minDimension * 0.24f)
            drawCircle(
                color = color.copy(alpha = ((1f - phase) * 0.55f).coerceIn(0f, 1f)),
                radius = ringR,
                center = center
            )
        }
        drawCircle(color = color, radius = baseR, center = center)
    }
}

@Composable
internal fun RadarField(
    accent: Color,
    size: Dp = 156.dp,
    active: Boolean = true,
    centerContent: @Composable () -> Unit
) {
    val reduce = rememberReduceMotion()
    val transition = rememberInfiniteTransition(label = "phonestream_radar")
    val waveClock by transition.animateFloat(
        initialValue = 0f,
        targetValue = 1f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 3000, easing = LinearEasing),
            repeatMode = RepeatMode.Restart
        ),
        label = "radar_wave"
    )
    val sweepDeg by transition.animateFloat(
        initialValue = 0f,
        targetValue = 360f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 4200, easing = LinearEasing),
            repeatMode = RepeatMode.Restart
        ),
        label = "radar_sweep"
    )
    val glowPulse by transition.animateFloat(
        initialValue = 0.88f,
        targetValue = 1.08f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2000),
            repeatMode = RepeatMode.Reverse
        ),
        label = "radar_glow"
    )

    Box(modifier = Modifier.size(size), contentAlignment = Alignment.Center) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val center = Offset(this.size.width / 2f, this.size.height / 2f)
            val maxR = this.size.minDimension * 0.48f

            // Subtle guide rings
            for (f in listOf(0.42f, 0.70f, 0.96f)) {
                drawCircle(
                    color = accent.copy(alpha = 0.14f),
                    radius = maxR * f,
                    center = center,
                    style = Stroke(width = 1.2.dp.toPx())
                )
            }

            if (active) {
                // Pulsing ambient center glow
                val gScale = if (reduce) 1f else glowPulse
                drawCircle(
                    brush = Brush.radialGradient(
                        colors = listOf(accent.copy(alpha = 0.28f), accent.copy(alpha = 0.08f), Color.Transparent),
                        center = center,
                        radius = maxR * 0.72f * gScale
                    ),
                    radius = maxR * 0.72f * gScale,
                    center = center
                )

                // 3 staggered expanding circular waves
                if (!reduce) {
                    for (i in 0 until 3) {
                        val p = (waveClock + i / 3f) % 1f
                        val r = maxR * (0.24f + p * 0.74f)
                        val alpha = ((1f - p).pow(1.4f) * 0.62f).coerceIn(0f, 1f)
                        drawCircle(
                            color = accent.copy(alpha = alpha),
                            radius = r,
                            center = center,
                            style = Stroke(width = 2.dp.toPx())
                        )
                    }

                    // Rotating scanning light wedge + bright leading line
                    val sweepR = maxR * 0.92f
                    val topLeft = Offset(center.x - sweepR, center.y - sweepR)
                    val arcSize = Size(sweepR * 2f, sweepR * 2f)
                    drawArc(
                        color = accent.copy(alpha = 0.16f),
                        startAngle = sweepDeg - 52f,
                        sweepAngle = 52f,
                        useCenter = true,
                        topLeft = topLeft,
                        size = arcSize
                    )
                    val rad = sweepDeg * (PI / 180.0)
                    val tip = Offset(
                        center.x + (cos(rad) * sweepR).toFloat(),
                        center.y + (sin(rad) * sweepR).toFloat()
                    )
                    drawLine(
                        color = accent.copy(alpha = 0.75f),
                        start = center,
                        end = tip,
                        strokeWidth = 2.dp.toPx(),
                        cap = StrokeCap.Round
                    )
                }
            }
        }
        centerContent()
    }
}

private fun sectionTipsFor(page: AppPage): Pair<String, List<String>> = when (page) {
    AppPage.HOME -> "Home Tips" to listOf(
        "Stream Device: browse, live stream, download, move, or upload files from a nearby PC or Android device.",
        "Share Device: expose your selected folder or storage offline so nearby devices can discover it on the radar.",
        "PC Direct Transfer (menu): share files, folders, or storage to Windows File Explorer with no PC app installed."
    )
    AppPage.BROWSE -> "Stream Device Tips" to listOf(
        "Tap any device orb inside the radar to connect automatically — no PIN required.",
        "For BLE discovery without Wi-Fi, turn on Bluetooth & Location on both devices; a PC host must click Start Server in Share Device and be on Wi-Fi/hotspot.",
        "Use the 3-dot menu on any file to stream Live (red), Download (green), Move (yellow), or Delete."
    )
    AppPage.SHARE -> "Share Device Tips" to listOf(
        "Keep Bluetooth & Location ON so nearby devices detect this phone over BLE before joining Wi-Fi.",
        "Your connection address stays hidden automatically once a device connects; press Back when idle to release Wi-Fi Direct/hotspot.",
        "To share a single folder instead of all storage, pick one before starting or in Settings."
    )
    AppPage.HISTORY -> "History Tips" to listOf(
        "Shows Live streams, Downloads (with destination folder), Moves, Uploads, and PC Direct transfers.",
        "Use the filter chips to narrow entries by action, or tap Clear to remove saved history."
    )
    AppPage.SETTINGS -> "Settings Tips" to listOf(
        "Download Folder sets where downloaded files are saved instead of Android/data.",
        "Live Shared Folder controls what Share Device exposes (default: whole storage). Stop the server before changing it."
    )
    AppPage.PRIVACY -> "Privacy & Policy Tips" to listOf(
        "X-Share collects zero personal data, analytics, or telemetry — all transfers stay directly on your local Wi-Fi or hotspot."
    )
    AppPage.PC_DIRECT -> "PC Direct Tips" to emptyList()
}

@Composable
private fun SectionTipsCard(title: String, bullets: List<String>) {
    Card(
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        shape = RoundedCornerShape(18.dp),
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 20.dp, vertical = 8.dp)
            .border(1.dp, Color(0xFF0284C7).copy(alpha = 0.28f), RoundedCornerShape(18.dp))
    ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Icon(Icons.Rounded.Info, contentDescription = null, tint = Color(0xFF0284C7), modifier = Modifier.size(18.dp))
                Text(title, fontWeight = FontWeight.Bold, fontSize = 13.sp)
            }
            bullets.forEach { b ->
                Text("• $b", fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

private data class RadarOrbitPeer(
    val id: String,
    val name: String,
    val platform: String,
    val isBle: Boolean,
    val selected: Boolean = false,
    val onClick: (() -> Unit)? = null
)

@Composable
private fun RadarOrbitStage(
    accent: Color,
    peers: List<RadarOrbitPeer>,
    centerIcon: ImageVector,
    interactive: Boolean
) {
    val reduce = rememberReduceMotion()
    val stageSize = if (peers.isEmpty()) 152.dp else 276.dp
    val floatTrans = rememberInfiniteTransition(label = "orbit_bob")
    val bobClock by floatTrans.animateFloat(
        initialValue = -3.5f,
        targetValue = 3.5f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2200, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse
        ),
        label = "bob_y"
    )
    // Up to 6 orbiting slots arranged nicely around the beacon ring
    val slots = listOf(
        0.dp to (-86).dp,
        102.dp to (-34).dp,
        (-102).dp to (-34).dp,
        82.dp to 66.dp,
        (-82).dp to 66.dp,
        0.dp to 88.dp
    )

    Box(modifier = Modifier.fillMaxWidth().height(stageSize), contentAlignment = Alignment.Center) {
        RadarField(accent = accent, size = if (peers.isEmpty()) 148.dp else 236.dp, active = true) {
            Box(
                modifier = Modifier.size(54.dp).background(accent, CircleShape),
                contentAlignment = Alignment.Center
            ) {
                Icon(centerIcon, contentDescription = null, tint = Color.White, modifier = Modifier.size(26.dp))
            }
        }
        peers.take(6).forEachIndexed { idx, p ->
            val (ox, oy) = slots[idx]
            val bobY = if (reduce) 0f else if (idx % 2 == 0) bobClock else -bobClock
            val orbColor = if (p.selected) Color(0xFF06B6D4) else if (p.isBle) Color(0xFF0284C7) else accent
            val shortName = if (p.name.length > 13) "${p.name.take(12)}…" else p.name
            val pillLabel = if (p.isBle) "$shortName · BLE" else shortName
            val pillBg = if (p.selected) {
                accent
            } else if (p.isBle) {
                Color(0xFF0284C7).copy(alpha = 0.16f)
            } else {
                MaterialTheme.colorScheme.surfaceVariant
            }
            val pillFg = if (p.selected) Color.White else MaterialTheme.colorScheme.onSurface

            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                modifier = Modifier
                    .offset(x = ox, y = oy + bobY.dp)
                    .let { mod ->
                        if (interactive && p.onClick != null) mod.clickable { p.onClick.invoke() } else mod
                    }
            ) {
                Box(
                    modifier = Modifier
                        .size(46.dp)
                        .background(orbColor.copy(alpha = if (p.selected) 0.24f else 0.14f), CircleShape)
                        .padding(3.dp)
                        .background(MaterialTheme.colorScheme.surface, CircleShape)
                        .border(if (p.selected || p.isBle) 2.dp else 1.5.dp, orbColor, CircleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        imageVector = deviceIcon(p.platform),
                        contentDescription = p.name,
                        tint = orbColor,
                        modifier = Modifier.size(22.dp)
                    )
                }
                Spacer(Modifier.height(3.dp))
                Box(
                    modifier = Modifier
                        .background(pillBg, RoundedCornerShape(999.dp))
                        .border(0.8.dp, orbColor.copy(alpha = 0.45f), RoundedCornerShape(999.dp))
                        .padding(horizontal = 7.dp, vertical = 2.dp)
                ) {
                    Text(
                        text = pillLabel,
                        fontSize = 10.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = pillFg,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis
                    )
                }
            }
        }
    }
}

@Composable
private fun ConnectionWaveBridge(
    receiverLabel: String,
    receiverPlatform: String,
    statusLabel: String = "Connecting…",
    accent: Color = Color(0xFF06B6D4),
    onCancel: (() -> Unit)? = null
) {
    val reduce = rememberReduceMotion()
    val transition = rememberInfiniteTransition(label = "conn_wave")
    val dashPhase by transition.animateFloat(
        initialValue = 36f,
        targetValue = 0f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1000, easing = LinearEasing),
            repeatMode = RepeatMode.Restart
        ),
        label = "wave_dash"
    )
    val pulseScale by transition.animateFloat(
        initialValue = 0.96f,
        targetValue = 1.07f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 1100),
            repeatMode = RepeatMode.Reverse
        ),
        label = "receiver_pulse"
    )

    Column(
        modifier = Modifier.fillMaxWidth().padding(vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.width(86.dp)) {
                Box(
                    modifier = Modifier
                        .size(54.dp)
                        .background(MaterialTheme.colorScheme.surface, CircleShape)
                        .border(2.dp, Color(0xFF2563EB).copy(alpha = 0.35f), CircleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(Icons.Rounded.Smartphone, contentDescription = null, tint = Color(0xFF2563EB), modifier = Modifier.size(26.dp))
                }
                Spacer(Modifier.height(6.dp))
                Text("This Device", fontSize = 11.sp, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
            }

            Canvas(modifier = Modifier.weight(1f).height(44.dp).padding(horizontal = 4.dp)) {
                val midY = this.size.height / 2f
                val w = this.size.width
                val path = Path().apply {
                    moveTo(0f, midY)
                    cubicTo(w * 0.25f, 4f, w * 0.75f, this@Canvas.size.height - 4f, w, midY)
                }
                drawPath(
                    path = path,
                    color = accent.copy(alpha = 0.2f),
                    style = Stroke(width = 3.dp.toPx(), cap = StrokeCap.Round)
                )
                drawPath(
                    path = path,
                    color = accent,
                    style = Stroke(
                        width = 3.5.dp.toPx(),
                        cap = StrokeCap.Round,
                        pathEffect = PathEffect.dashPathEffect(floatArrayOf(18f, 18f), if (reduce) 0f else dashPhase)
                    )
                )
            }

            Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.width(86.dp)) {
                Box(
                    modifier = Modifier
                        .scale(if (reduce) 1f else pulseScale)
                        .size(62.dp)
                        .background(accent.copy(alpha = 0.16f), CircleShape)
                        .padding(5.dp)
                        .background(MaterialTheme.colorScheme.surface, CircleShape)
                        .border(2.dp, accent, CircleShape),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(deviceIcon(receiverPlatform), contentDescription = null, tint = Color(0xFF2563EB), modifier = Modifier.size(28.dp))
                }
                Spacer(Modifier.height(6.dp))
                Text(
                    receiverLabel.ifBlank { "Host" },
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }

        Row(
            modifier = Modifier
                .background(accent.copy(alpha = 0.14f), RoundedCornerShape(999.dp))
                .border(1.dp, accent.copy(alpha = 0.4f), RoundedCornerShape(999.dp))
                .padding(horizontal = 14.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            PulsingStatusDot(color = accent, active = true, size = 10.dp)
            Text(statusLabel, fontSize = 12.sp, fontWeight = FontWeight.Bold, color = Color(0xFF0284C7))
        }
        if (onCancel != null) {
            OutlinedButton(
                onClick = onCancel,
                shape = RoundedCornerShape(999.dp),
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 6.dp)
            ) {
                Icon(Icons.Rounded.Close, contentDescription = "Cancel", modifier = Modifier.size(16.dp))
                Spacer(Modifier.width(6.dp))
                Text("Cancel", fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
            }
        }
    }
}

@Composable
private fun HomeScreen(
    serviceStatus: ServerStatus,
    recentHistory: List<HistoryEntry>,
    onOpenStream: () -> Unit,
    onOpenShare: () -> Unit,
    onOpenHistory: () -> Unit
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Card(
            colors = CardDefaults.cardColors(containerColor = Color(0xFF2563EB)),
            shape = RoundedCornerShape(24.dp),
            modifier = Modifier.fillMaxWidth().clickable { onOpenStream() }
        ) {
            Row(
                modifier = Modifier.padding(22.dp).fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                Box(
                    modifier = Modifier.size(52.dp).background(Color.White.copy(alpha = 0.2f), RoundedCornerShape(16.dp)),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(Icons.Rounded.FolderOpen, contentDescription = null, tint = Color.White, modifier = Modifier.size(28.dp))
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text("Stream Device", fontSize = 19.sp, fontWeight = FontWeight.Bold, color = Color.White)
                }
                Icon(Icons.Rounded.ChevronRight, contentDescription = null, tint = Color.White)
            }
        }

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(24.dp),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
            modifier = Modifier.fillMaxWidth().clickable { onOpenShare() }
        ) {
            Row(
                modifier = Modifier.padding(22.dp).fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(16.dp)
            ) {
                Box(
                    modifier = Modifier.size(52.dp).background(Color(0xFFECFDF5), RoundedCornerShape(16.dp)),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(Icons.Rounded.SettingsInputAntenna, contentDescription = null, tint = Color(0xFF059669), modifier = Modifier.size(28.dp))
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text("Share Device", fontSize = 19.sp, fontWeight = FontWeight.Bold)
                    if (serviceStatus.running) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            PulsingStatusDot(color = Color(0xFF10B981), active = true, size = 10.dp)
                            Text(
                                if (serviceStatus.clientConnected) "Connected" else "Running",
                                fontSize = 12.sp,
                                color = Color(0xFF059669)
                            )
                        }
                    }
                }
                Icon(Icons.Rounded.ChevronRight, contentDescription = null, tint = Color(0xFF94A3B8))
            }
        }

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(22.dp),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Recent History", fontWeight = FontWeight.Bold, fontSize = 16.sp)
                    TextButton(onClick = onOpenHistory) { Text("View all") }
                }
                if (recentHistory.isEmpty()) {
                    Text(
                        "No history yet.",
                        fontSize = 12.sp,
                        color = Color(0xFF64748B)
                    )
                } else {
                    recentHistory.forEach { item ->
                        val (label, prep, color) = actionMeta(item.action)
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp)
                        ) {
                            Box(
                                modifier = Modifier
                                    .background(color.copy(alpha = 0.14f), RoundedCornerShape(999.dp))
                                    .padding(horizontal = 8.dp, vertical = 3.dp)
                            ) {
                                Text(label, fontSize = 10.sp, fontWeight = FontWeight.Bold, color = color)
                            }
                            Column(modifier = Modifier.weight(1f)) {
                                Text(item.fileName, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                Text(
                                    "$prep ${item.peerName}${if (item.size > 0) " • ${formatSize(item.size)}" else ""}",
                                    fontSize = 11.sp,
                                    color = Color(0xFF64748B)
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HistoryScreen(items: List<HistoryEntry>, onClear: () -> Unit) {
    var filter by remember { mutableStateOf("all") }
    val filtered = items.filter {
        when (filter) {
            "all" -> true
            "live" -> it.action == "live" || it.action == "stream"
            else -> it.action == filter
        }
    }
    val fmt = remember { SimpleDateFormat("MMM d, HH:mm", Locale.getDefault()) }

    Column(modifier = Modifier.fillMaxSize().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            Row(modifier = Modifier.weight(1f).horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                listOf("all" to "All", "live" to "Live", "download" to "Downloaded", "move" to "Moved", "upload" to "Uploaded").forEach { (id, lbl) ->
                    FilterChip(
                        selected = filter == id,
                        onClick = { filter = id },
                        label = { Text(lbl, fontSize = 12.sp) }
                    )
                }
            }
            if (items.isNotEmpty()) {
                TextButton(onClick = onClear) { Text("Clear", color = Color(0xFFE11D48)) }
            }
        }
        if (filtered.isEmpty()) {
            Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text("No history entries yet.", color = Color(0xFF64748B))
            }
        } else {
            LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                items(filtered) { item ->
                    val (label, prep, color) = actionMeta(item.action)
                    Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface), shape = RoundedCornerShape(16.dp), modifier = Modifier.fillMaxWidth()) {
                        Row(modifier = Modifier.padding(14.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Box(
                                modifier = Modifier.background(color.copy(alpha = 0.14f), RoundedCornerShape(10.dp)).padding(horizontal = 8.dp, vertical = 6.dp)
                            ) {
                                Text(label.uppercase(), fontSize = 10.sp, fontWeight = FontWeight.Bold, color = color)
                            }
                            Column(modifier = Modifier.weight(1f)) {
                                Text(item.fileName, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                val timeStr = if (item.tsMs > 0) " • ${fmt.format(Date(item.tsMs))}" else ""
                                Text(
                                    "$prep ${item.peerName}${if (item.size > 0) " • ${formatSize(item.size)}" else ""}$timeStr",
                                    fontSize = 11.sp,
                                    color = Color(0xFF64748B)
                                )
                                if (item.detail.isNotBlank()) {
                                    Text(item.detail, fontSize = 10.sp, fontFamily = FontFamily.Monospace, color = Color(0xFF94A3B8), maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsScreen(
    downloadDirOrUri: String,
    shareRootPath: String,
    serverRunning: Boolean,
    onUpdateDownloadDir: (String) -> Unit,
    onUpdateShareRoot: (String) -> Unit
) {
    val context = LocalContext.current
    val downloadFolderPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) {
            try {
                context.contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                )
            } catch (_: Exception) {
            }
            val direct = PhoneStreamClient.resolveTreeUriToPath(uri)
            val saved = direct?.takeIf { File(it).canWrite() } ?: uri.toString()
            onUpdateDownloadDir(saved)
            Toast.makeText(context, "Download folder: ${PhoneStreamClient.folderDisplayLabel(saved)}", Toast.LENGTH_SHORT).show()
        }
    }
    val shareFolderPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) {
            val resolved = PhoneStreamClient.resolveTreeUriToPath(uri)
            if (resolved != null && File(resolved).isDirectory) {
                onUpdateShareRoot(resolved)
                Toast.makeText(context, "Shared folder: ${PhoneStreamClient.folderDisplayLabel(resolved)}", Toast.LENGTH_SHORT).show()
            } else {
                Toast.makeText(context, "Choose a folder on internal storage or SD card.", Toast.LENGTH_LONG).show()
            }
        }
    }

    Column(
        modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Text("This device: ${ownDeviceName()}", fontSize = 13.sp, color = Color(0xFF64748B))

        Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface), shape = RoundedCornerShape(20.dp), modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("Download Folder", fontWeight = FontWeight.Bold, fontSize = 16.sp)
                Text(
                    text = PhoneStreamClient.folderDisplayLabel(downloadDirOrUri),
                    fontFamily = FontFamily.Monospace,
                    fontSize = 13.sp,
                    color = Color(0xFF059669),
                    fontWeight = FontWeight.SemiBold
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        onClick = { downloadFolderPicker.launch(null) },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Text("Choose Folder", fontWeight = FontWeight.Bold)
                    }
                    OutlinedButton(
                        onClick = {
                            onUpdateDownloadDir("")
                            Toast.makeText(context, "Reset to Downloads/X-Share", Toast.LENGTH_SHORT).show()
                        },
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Text("Default")
                    }
                }
            }
        }

        Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface), shape = RoundedCornerShape(20.dp), modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("Live Shared Folder", fontWeight = FontWeight.Bold, fontSize = 16.sp)
                Text(
                    text = if (shareRootPath.isBlank()) "Whole Device Storage (/storage/emulated/0)" else shareRootPath,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 12.sp,
                    color = Color(0xFF2563EB),
                    fontWeight = FontWeight.SemiBold
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(
                        enabled = !serverRunning,
                        onClick = { shareFolderPicker.launch(null) },
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Text("Choose Folder", fontWeight = FontWeight.Bold)
                    }
                    OutlinedButton(
                        enabled = !serverRunning,
                        onClick = {
                            onUpdateShareRoot("")
                            Toast.makeText(context, "Reset to whole storage", Toast.LENGTH_SHORT).show()
                        },
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Text("Whole Storage")
                    }
                }
                if (serverRunning) {
                    Text("Stop the server before changing the shared folder.", fontSize = 11.sp, color = Color(0xFFD97706))
                }
            }
        }
    }
}

@Composable
private fun SharePhoneScreen(
    serviceStatus: ServerStatus,
    hasAllFilesAccess: Boolean,
    shareRootPath: String,
    onUpdateShareRoot: (String) -> Unit,
    onRequestAllFilesAccess: () -> Unit,
    onStartServer: (String, Int, String, Boolean) -> Unit,
    onStopServer: () -> Unit
) {
    val context = LocalContext.current
    var localIp by remember { mutableStateOf(NetworkUtils.getLocalIpv4()) }
    var hotspotOn by remember { mutableStateOf(HotspotController.isHotspotEnabled(context)) }
    var showHotspotReminder by remember { mutableStateOf(false) }
    val port = 8080
    val running = serviceStatus.running
    val clientConnected = running && serviceStatus.clientConnected
    val displayIp = if (running && serviceStatus.bindIp.isNotBlank()) serviceStatus.bindIp else localIp
    var nearbyLanPeers by remember { mutableStateOf<List<DiscoveredHost>>(emptyList()) }
    var nearbyBlePeers by remember { mutableStateOf<List<BleTransport.BlePeer>>(emptyList()) }
    var bleGranted by remember { mutableStateOf(BleTransport.hasPermissions(context)) }
    var bleAutoRequested by remember { mutableStateOf(false) }
    val bleAdvertiseError by BleTransport.advertiseError.collectAsState()
    val bleAdvertising by BleTransport.advertisingActive.collectAsState()
    val bleScanError by BleTransport.scanError.collectAsState()
    val latestDisplayIp by rememberUpdatedState(displayIp)
    val blePermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { _ ->
        bleGranted = BleTransport.hasPermissions(context)
    }

    DisposableEffect(running, clientConnected, bleGranted) {
        if (running && !clientConnected) {
            val selfName = ownDeviceName()
            val stopLan = PhoneStreamClient.startDiscovery(context) { list ->
                val curIp = latestDisplayIp
                nearbyLanPeers = list.filter { peer ->
                    !(peer.host == curIp && peer.port == port) &&
                        !peer.name.equals(selfName, ignoreCase = true)
                }
            }
            val stopBle = if (bleGranted) {
                BleTransport.startScanning(context) { peers ->
                    nearbyBlePeers = peers.filter { !it.name.equals(selfName, ignoreCase = true) }
                }
            } else {
                {}
            }
            onDispose {
                stopLan()
                stopBle()
            }
        } else {
            nearbyLanPeers = emptyList()
            nearbyBlePeers = emptyList()
            onDispose { }
        }
    }

    LaunchedEffect(Unit) {
        if (!bleGranted && !bleAutoRequested) {
            bleAutoRequested = true
            blePermLauncher.launch(BleTransport.requiredPermissions())
        }
    }

    DisposableEffect(context) {
        val act = context as? ComponentActivity
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            if (event == androidx.lifecycle.Lifecycle.Event.ON_RESUME) {
                bleGranted = BleTransport.hasPermissions(context)
                hotspotOn = HotspotController.isHotspotEnabled(context)
                localIp = NetworkUtils.getLocalIpv4()
            }
        }
        act?.lifecycle?.addObserver(observer)
        onDispose { act?.lifecycle?.removeObserver(observer) }
    }

    val bleCredentialProvider: () -> BleTransport.CredentialProvider? = remember(port, shareRootPath) {
        val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())
        val fn: () -> BleTransport.CredentialProvider? = {
            val cur = FileServerService.status.value
            if (!cur.running) {
                mainHandler.post {
                    if (!FileServerService.status.value.running) {
                        onStartServer("", port, shareRootPath, true)
                    }
                }
                val deadline = System.currentTimeMillis() + 12_000L
                while (System.currentTimeMillis() < deadline && !FileServerService.status.value.running) {
                    if (FileServerService.status.value.error != null) break
                    try {
                        Thread.sleep(200L)
                    } catch (_: InterruptedException) {
                        break
                    }
                }
            }
            val live = FileServerService.status.value
            if (!live.running) {
                null
            } else {
                BleTransport.CredentialProvider(
                    ssid = live.hotspotSsid,
                    password = live.hotspotPassword,
                    hostIp = live.bindIp.ifBlank { NetworkUtils.getLocalIpv4() },
                    port = live.port,
                    networkChoice = when {
                        live.isWifiDirect -> "wifi_direct"
                        live.hotspotSsid.isNotBlank() -> "android_local_only_hotspot"
                        else -> "existing_wifi"
                    }
                )
            }
        }
        fn
    }

    // Pre-connection BLE advertising: nearby Windows / Android X-Share apps see this phone
    // before joining any Wi-Fi. When a peer taps it, X-Share spins up 5 GHz Wi-Fi Direct
    // on demand and returns the encrypted credentials over BLE GATT (zero passwords broadcast!).
    DisposableEffect(bleGranted, running, shareRootPath) {
        if (bleGranted) {
            BleTransport.startHostAdvertising(
                context = context,
                hosting = true,
                hotspotCapable = HotspotController.hasHotspotPermission(context),
                provider = bleCredentialProvider
            )
        }
        onDispose {
            if (!FileServerService.status.value.running) {
                BleTransport.stopHostAdvertising()
            }
        }
    }

    LaunchedEffect(running, clientConnected) {
        if (!clientConnected) {
            while (true) {
                delay(2000L)
                localIp = NetworkUtils.getLocalIpv4()
                hotspotOn = HotspotController.isHotspotEnabled(context)
            }
        }
    }

    val shareFolderPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) {
            val resolved = PhoneStreamClient.resolveTreeUriToPath(uri)
            if (resolved != null && File(resolved).isDirectory) {
                onUpdateShareRoot(resolved)
                Toast.makeText(context, "Sharing: ${PhoneStreamClient.folderDisplayLabel(resolved)}", Toast.LENGTH_SHORT).show()
            } else {
                Toast.makeText(context, "Choose a folder on internal storage or SD card.", Toast.LENGTH_LONG).show()
            }
        }
    }

    val doStartServer: (Boolean) -> Unit = { forceHotspot ->
        localIp = NetworkUtils.getLocalIpv4()
        hotspotOn = HotspotController.isHotspotEnabled(context)
        onStartServer("", port, shareRootPath, forceHotspot)
    }

    val hotspotPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { _ ->
        hotspotOn = HotspotController.isHotspotEnabled(context)
        if (hotspotOn || HotspotController.hasHotspotPermission(context)) {
            doStartServer(true)
        } else {
            showHotspotReminder = true
        }
    }

    val startWithAutoHotspot: () -> Unit = {
        hotspotOn = HotspotController.isHotspotEnabled(context)
        when {
            hotspotOn -> doStartServer(false)
            HotspotController.hasHotspotPermission(context) -> doStartServer(true)
            else -> hotspotPermLauncher.launch(HotspotController.requiredHotspotPermissions())
        }
    }

    if (showHotspotReminder) {
        HotspotReminderDialog(
            onDismiss = { showHotspotReminder = false },
            onOpenSettings = { HotspotController.openHotspotSettings(context) },
            onContinue = {
                showHotspotReminder = false
                hotspotOn = HotspotController.isHotspotEnabled(context)
                if (hotspotOn || HotspotController.hasHotspotPermission(context)) {
                    doStartServer(!hotspotOn)
                } else {
                    Toast.makeText(
                        context,
                        "Allow Nearby Wi-Fi / Location permission or turn on Mobile Hotspot first.",
                        Toast.LENGTH_LONG
                    ).show()
                }
            }
        )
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
                Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(errMsg, fontSize = 13.sp, color = Color(0xFF991B1B))
                    Row(
                        modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        if (!HotspotController.isLocationEnabled(context)) {
                            Button(
                                onClick = { HotspotController.openLocationSettings(context) },
                                colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFDC2626)),
                                shape = RoundedCornerShape(999.dp)
                            ) {
                                Text("Turn On Location", fontSize = 12.sp)
                            }
                        }
                        if (!HotspotController.hasHotspotPermission(context)) {
                            OutlinedButton(
                                onClick = { HotspotController.openAppSettings(context) },
                                shape = RoundedCornerShape(999.dp)
                            ) {
                                Text("App Permissions", fontSize = 12.sp, color = Color(0xFF991B1B))
                            }
                        }
                        OutlinedButton(
                            onClick = { HotspotController.openHotspotSettings(context) },
                            shape = RoundedCornerShape(999.dp)
                        ) {
                            Text("Open Hotspot", fontSize = 12.sp, color = Color(0xFF991B1B))
                        }
                    }
                }
            }
        }

        AnimatedContent(
            targetState = clientConnected,
            transitionSpec = {
                (fadeIn(tween(260)) + scaleIn(initialScale = 0.95f)) togetherWith
                    (fadeOut(tween(180)) + scaleOut(targetScale = 0.95f))
            },
            label = "share_state"
        ) { isConnected ->
            if (isConnected) {
                // HIDE radar and connection address completely once a device connects — keep only connected checkmark!
                Card(
                    colors = CardDefaults.cardColors(containerColor = Color(0xFFECFDF5)),
                    shape = RoundedCornerShape(24.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(
                        modifier = Modifier.padding(26.dp).fillMaxWidth(),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(12.dp)
                    ) {
                        Box(
                            modifier = Modifier.size(72.dp).background(Color(0xFF10B981), CircleShape),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(Icons.Rounded.CheckCircle, contentDescription = "Connected", tint = Color.White, modifier = Modifier.size(42.dp))
                        }
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            PulsingStatusDot(color = Color(0xFF059669), active = true, size = 12.dp)
                            Text("Connected — File Sharing Active", fontWeight = FontWeight.Bold, fontSize = 18.sp, color = Color(0xFF065F46))
                        }
                        Text(
                            "Connection address is hidden while a device is connected.",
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
                Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                    if (running) {
                        Card(
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                            shape = RoundedCornerShape(24.dp),
                            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Column(
                                modifier = Modifier.fillMaxWidth().padding(vertical = 18.dp, horizontal = 16.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(8.dp)
                            ) {
                                val shareOrbitPeers = buildList {
                                    val seenNames = mutableSetOf<String>()
                                    nearbyLanPeers.forEach { peer ->
                                        seenNames.add(peer.name.trim().lowercase(Locale.ROOT))
                                        add(
                                            RadarOrbitPeer(
                                                id = "lan:${peer.host}:${peer.port}",
                                                name = peer.name,
                                                platform = inferPlatformFromName(peer.name, peer.platform),
                                                isBle = false
                                            )
                                        )
                                    }
                                    nearbyBlePeers.forEach { bp ->
                                        if (!seenNames.contains(bp.name.trim().lowercase(Locale.ROOT))) {
                                            add(
                                                RadarOrbitPeer(
                                                    id = "ble:${bp.address}",
                                                    name = bp.name,
                                                    platform = inferPlatformFromName(bp.name, bp.platform),
                                                    isBle = true
                                                )
                                            )
                                        }
                                    }
                                }
                                Text("Nearby Device", fontSize = 16.sp, fontWeight = FontWeight.Bold)
                                RadarOrbitStage(
                                    accent = Color(0xFF10B981),
                                    peers = shareOrbitPeers,
                                    centerIcon = Icons.Rounded.SettingsInputAntenna,
                                    interactive = false
                                )
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                                    PulsingStatusDot(color = Color(0xFF10B981), active = true, size = 11.dp)
                                    Text(
                                        if (shareOrbitPeers.isEmpty()) "Scanning…"
                                        else "${shareOrbitPeers.size} nearby",
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Bold,
                                        color = Color(0xFF059669)
                                    )
                                }
                                val blePermMissing = !bleGranted || bleAdvertiseError == "Bluetooth permissions not granted."
                                if (blePermMissing) {
                                    Column(
                                        modifier = Modifier.fillMaxWidth().padding(top = 4.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                        verticalArrangement = Arrangement.spacedBy(6.dp)
                                    ) {
                                        Text(
                                            "Bluetooth permission needed",
                                            fontSize = 11.sp,
                                            color = Color(0xFFB45309)
                                        )
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            OutlinedButton(
                                                onClick = { blePermLauncher.launch(BleTransport.requiredPermissions()) },
                                                shape = RoundedCornerShape(999.dp)
                                            ) {
                                                Icon(Icons.Rounded.Bluetooth, contentDescription = null, modifier = Modifier.size(16.dp))
                                                Spacer(Modifier.width(6.dp))
                                                Text("Allow Bluetooth", fontSize = 12.sp)
                                            }
                                            OutlinedButton(
                                                onClick = { HotspotController.openAppSettings(context) },
                                                shape = RoundedCornerShape(999.dp)
                                            ) {
                                                Text("App Permissions", fontSize = 12.sp)
                                            }
                                        }
                                    }
                                } else if (bleAdvertiseError != null) {
                                    Text(
                                        "BLE: $bleAdvertiseError",
                                        fontSize = 11.sp,
                                        color = Color(0xFFB45309)
                                    )
                                } else if (bleAdvertising) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp)
                                    ) {
                                        PulsingStatusDot(color = Color(0xFF0284C7), active = true, size = 8.dp)
                                        Text(
                                            "BLE active",
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.Medium,
                                            color = Color(0xFF0284C7)
                                        )
                                    }
                                }
                                if (bleGranted && bleScanError != null) {
                                    Text(
                                        "BLE scan: $bleScanError",
                                        fontSize = 11.sp,
                                        color = Color(0xFFB45309)
                                    )
                                }
                            }
                        }
                    }

                    if (!running) {
                        Card(
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                            shape = RoundedCornerShape(24.dp),
                            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Column(modifier = Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Text(
                                        text = "Server Stopped",
                                        fontWeight = FontWeight.Bold,
                                        color = Color(0xFF64748B)
                                    )
                                    IconButton(onClick = {
                                        localIp = NetworkUtils.getLocalIpv4()
                                        hotspotOn = HotspotController.isHotspotEnabled(context)
                                        bleGranted = BleTransport.hasPermissions(context)
                                        if (bleGranted) {
                                            BleTransport.startHostAdvertising(
                                                context = context,
                                                hosting = true,
                                                hotspotCapable = HotspotController.hasHotspotPermission(context),
                                                provider = bleCredentialProvider
                                            )
                                        }
                                    }) {
                                        Icon(Icons.Rounded.Refresh, contentDescription = "Refresh status")
                                    }
                                }

                                val blePermMissing = !bleGranted || bleAdvertiseError == "Bluetooth permissions not granted."
                                if (blePermMissing) {
                                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                        Text(
                                            "Bluetooth permission needed",
                                            fontSize = 11.sp,
                                            color = Color(0xFFB45309)
                                        )
                                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                            OutlinedButton(
                                                onClick = { blePermLauncher.launch(BleTransport.requiredPermissions()) },
                                                shape = RoundedCornerShape(999.dp)
                                            ) {
                                                Icon(Icons.Rounded.Bluetooth, contentDescription = null, modifier = Modifier.size(16.dp))
                                                Spacer(Modifier.width(6.dp))
                                                Text("Allow Bluetooth", fontSize = 12.sp)
                                            }
                                            OutlinedButton(
                                                onClick = { HotspotController.openAppSettings(context) },
                                                shape = RoundedCornerShape(999.dp)
                                            ) {
                                                Text("App Permissions", fontSize = 12.sp)
                                            }
                                        }
                                    }
                                } else if (bleAdvertiseError != null) {
                                    Text(
                                        "BLE: $bleAdvertiseError",
                                        fontSize = 11.sp,
                                        color = Color(0xFFB45309)
                                    )
                                } else if (bleAdvertising) {
                                    Row(
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(6.dp)
                                    ) {
                                        PulsingStatusDot(color = Color(0xFF0284C7), active = true, size = 8.dp)
                                        Text(
                                            "BLE active",
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.Medium,
                                            color = Color(0xFF0284C7)
                                        )
                                    }
                                }
                                HorizontalDivider(color = Color(0xFFE2E8F0))
                                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    Text("SHARED FOLDER", fontSize = 11.sp, fontWeight = FontWeight.SemiBold, color = Color(0xFF64748B))
                                    Text(
                                        text = if (shareRootPath.isBlank()) "Whole Device Storage (/storage/emulated/0)" else shareRootPath,
                                        fontSize = 12.sp,
                                        fontFamily = FontFamily.Monospace,
                                        color = MaterialTheme.colorScheme.onSurface
                                    )
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        OutlinedButton(
                                            onClick = { shareFolderPicker.launch(null) },
                                            shape = RoundedCornerShape(999.dp)
                                        ) {
                                            Text("Choose Folder", fontSize = 12.sp)
                                        }
                                        if (shareRootPath.isNotBlank()) {
                                            TextButton(onClick = { onUpdateShareRoot("") }) {
                                                Text("Whole Storage", fontSize = 12.sp)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                if (!running) {
                    Button(
                        onClick = {
                            hotspotOn = HotspotController.isHotspotEnabled(context)
                            if (!hotspotOn && !HotspotController.isWifiConnected(context)) {
                                startWithAutoHotspot()
                            } else {
                                doStartServer(false)
                            }
                        },
                        modifier = Modifier.weight(1f).height(52.dp),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.PlayArrow, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Start Server", fontWeight = FontWeight.Bold)
                    }
                    OutlinedButton(
                        onClick = {
                            hotspotOn = HotspotController.isHotspotEnabled(context)
                            if (!hotspotOn) {
                                startWithAutoHotspot()
                            } else {
                                Toast.makeText(context, "Mobile Hotspot is ON!", Toast.LENGTH_SHORT).show()
                                doStartServer(false)
                            }
                        },
                        modifier = Modifier.height(52.dp),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.WifiTethering, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(if (hotspotOn) "Hotspot ON" else "Hotspot")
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
    }
}

@Composable
private fun EntryPreviewBox(
    entry: RemoteEntry,
    host: String,
    port: Int,
    streamToken: String,
    large: Boolean
) {
    val vis = classifyEntry(entry)
    var bmp by remember(entry.path, streamToken) { mutableStateOf<Bitmap?>(null) }

    LaunchedEffect(entry.path, streamToken) {
        if (vis.isImage && streamToken.isNotBlank()) {
            val url = PhoneStreamClient.buildStreamUrl(host, port, entry.path, streamToken)
            val loaded = withContext(Dispatchers.IO) {
                PhoneStreamClient.loadImageThumbnail(url, if (large) 320 else 120)
            }
            if (loaded != null) bmp = loaded
        }
    }

    Box(
        modifier = (if (large) Modifier.fillMaxWidth().height(104.dp) else Modifier.size(44.dp))
            .clip(RoundedCornerShape(12.dp))
            .background(vis.bg),
        contentAlignment = Alignment.Center
    ) {
        val bitmap = bmp
        if (bitmap != null) {
            Image(
                bitmap = bitmap.asImageBitmap(),
                contentDescription = entry.name,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize()
            )
            if (large) {
                Box(
                    modifier = Modifier
                        .align(Alignment.BottomStart)
                        .padding(6.dp)
                        .background(Color.Black.copy(alpha = 0.65f), RoundedCornerShape(6.dp))
                        .padding(horizontal = 5.dp, vertical = 2.dp)
                ) {
                    Text(vis.badge, fontSize = 9.sp, fontWeight = FontWeight.Bold, color = Color.White)
                }
            }
        } else {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Icon(
                    imageVector = vis.icon,
                    contentDescription = null,
                    tint = vis.fg,
                    modifier = Modifier.size(if (large) 36.dp else 24.dp)
                )
                if (large && !entry.isDir) {
                    Box(
                        modifier = Modifier
                            .background(vis.fg.copy(alpha = 0.14f), RoundedCornerShape(6.dp))
                            .padding(horizontal = 6.dp, vertical = 2.dp)
                    ) {
                        Text(vis.badge, fontSize = 9.sp, fontWeight = FontWeight.Bold, color = vis.fg)
                    }
                }
            }
        }
    }
}

private data class LocalMovePickerState(
    val item: RemoteEntry,
    val dirPath: String,
    val treeUri: String
)

private fun uniqueLocalDir(parent: File, name: String): File {
    val clean = name.replace(Regex("[\\\\/:*?\"<>|\\p{Cntrl}]"), "_").trim()
        .ifEmpty { "folder_${System.currentTimeMillis()}" }
    val first = File(parent, clean)
    if (!first.exists()) return first
    for (n in 1..9999) {
        val candidate = File(parent, "$clean ($n)")
        if (!candidate.exists()) return candidate
    }
    return File(parent, "$clean-${System.currentTimeMillis()}")
}

private fun createSafFileInDir(
    context: Context,
    treeUri: Uri,
    parentDocId: String,
    fileName: String,
    displayLabel: String
): DownloadTarget {
    val cleanName = fileName.replace(Regex("[\\\\/:*?\"<>|\\p{Cntrl}]"), "_").trim()
        .ifEmpty { "file_${System.currentTimeMillis()}" }
    val mime = PhoneStreamClient.guessStreamMime(cleanName).let { if (it == "*/*") "application/octet-stream" else it }
    val parentUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, parentDocId)
    val createdUri = DocumentsContract.createDocument(context.contentResolver, parentUri, mime, cleanName)
        ?: throw RuntimeException("Could not create '$cleanName' in chosen folder.")
    val out = context.contentResolver.openOutputStream(createdUri)
        ?: throw RuntimeException("Could not open stream for '$cleanName'.")
    return DownloadTarget(
        outputStream = out,
        displayLabel = displayLabel,
        fullPathLabel = "$displayLabel/$cleanName",
        onAbort = {
            try { DocumentsContract.deleteDocument(context.contentResolver, createdUri) } catch (_: Exception) {}
        }
    )
}

@Composable
private fun BrowseAndStreamScreen(
    downloadDirOrUri: String,
    hasAllFilesAccess: Boolean,
    onRecordHistory: (String, String, String, Long, String) -> Unit,
    onRegisterBackHandler: ((() -> Boolean)?) -> Unit = {}
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()

    var discovered by remember { mutableStateOf<List<DiscoveredHost>>(emptyList()) }
    var blePeers by remember { mutableStateOf<List<BleTransport.BlePeer>>(emptyList()) }
    var browseBleGranted by remember { mutableStateOf(BleTransport.hasPermissions(context)) }
    val browseBleScanError by BleTransport.scanError.collectAsState()
    var browseBleAutoRequested by remember { mutableStateOf(false) }
    val browseBlePermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { _ ->
        browseBleGranted = BleTransport.hasPermissions(context)
    }

    LaunchedEffect(Unit) {
        if (!browseBleGranted && !browseBleAutoRequested) {
            browseBleAutoRequested = true
            browseBlePermLauncher.launch(BleTransport.requiredPermissions())
        }
    }

    DisposableEffect(context) {
        val act = context as? ComponentActivity
        val observer = androidx.lifecycle.LifecycleEventObserver { _, event ->
            if (event == androidx.lifecycle.Lifecycle.Event.ON_RESUME) {
                browseBleGranted = BleTransport.hasPermissions(context)
            }
        }
        act?.lifecycle?.addObserver(observer)
        onDispose { act?.lifecycle?.removeObserver(observer) }
    }
    val wifiConnector = remember { WifiConnector(context) }
    var securityBadge by remember { mutableStateOf("") }
    var host by remember { mutableStateOf("") }
    var portStr by remember { mutableStateOf("8080") }
    var pin by remember { mutableStateOf("") }

    var connected by remember { mutableStateOf(false) }
    var connectedLabel by remember { mutableStateOf("") }
    var connectedPlatform by remember { mutableStateOf("") }
    var sessionId by remember { mutableStateOf("") }
    var streamToken by remember { mutableStateOf("") }
    var viewGrid by remember { mutableStateOf(true) }
    var currentPath by remember { mutableStateOf("") }
    var entries by remember { mutableStateOf<List<RemoteEntry>>(emptyList()) }
    var busy by remember { mutableStateOf(false) }
    var connectGen by remember { mutableStateOf(0L) }
    var connectStatusLabel by remember { mutableStateOf("Connecting…") }
    var errorMsg by remember { mutableStateOf<String?>(null) }

    var actionEntry by remember { mutableStateOf<RemoteEntry?>(null) }
    var confirmDelete by remember { mutableStateOf<RemoteEntry?>(null) }
    var moveSystemChoice by remember { mutableStateOf<RemoteEntry?>(null) }
    var moveHostState by remember { mutableStateOf<Pair<RemoteEntry, String>?>(null) }
    var localMoveState by remember { mutableStateOf<LocalMovePickerState?>(null) }
    var pickerFolders by remember { mutableStateOf<List<RemoteEntry>>(emptyList()) }
    var pickerBusy by remember { mutableStateOf(false) }

    var progress by remember { mutableStateOf<TransferProgressState?>(null) }
    var transferGen by remember { mutableStateOf(0L) }
    var activeCancel by remember { mutableStateOf<AtomicBoolean?>(null) }
    var streamPreview by remember { mutableStateOf<Triple<RemoteEntry, String, String>?>(null) }

    val portNum = portStr.toIntOrNull()?.coerceIn(1, 65535) ?: 8080
    val hostLbl = connectedLabel.ifBlank { "Remote Device" }

    DisposableEffect(Unit) {
        onDispose {
            wifiConnector.disconnect()
        }
    }

    fun dismissActiveTransfer() {
        transferGen += 1L
        activeCancel?.set(true)
        activeCancel = null
        progress = null
    }

    fun forceDisconnected(message: String?) {
        connectGen += 1L
        dismissActiveTransfer()
        wifiConnector.disconnect()
        connected = false
        busy = false
        sessionId = ""
        streamToken = ""
        securityBadge = ""
        streamPreview = null
        actionEntry = null
        confirmDelete = null
        moveSystemChoice = null
        moveHostState = null
        localMoveState = null
        entries = emptyList()
        currentPath = ""
        pin = ""
        errorMsg = message
    }

    fun recordAndReport(action: String, fileName: String, size: Long, detail: String) {
        val h = host
        val p = portNum
        val k = pin
        val remoteLabel = connectedLabel.ifBlank { "Remote Device" }
        val selfName = ownDeviceName()
        onRecordHistory(action, fileName, "$remoteLabel ↔ $selfName", size, detail)
        if (h.isNotBlank()) {
            scope.launch(Dispatchers.IO) {
                PhoneStreamClient.reportActivity(h, p, k, action, fileName, size, selfName, detail)
            }
        }
    }

    val localMoveTreePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        val current = localMoveState ?: return@rememberLauncherForActivityResult
        if (uri == null) return@rememberLauncherForActivityResult
        try {
            val flags = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            context.contentResolver.takePersistableUriPermission(uri, flags)
        } catch (_: Exception) {
        }
        val resolved = PhoneStreamClient.resolveTreeUriToPath(uri)
        val resolvedDir = resolved?.let { File(it) }
        localMoveState = if (resolvedDir != null && (resolvedDir.exists() || resolvedDir.mkdirs()) && resolvedDir.canWrite()) {
            current.copy(dirPath = resolvedDir.absolutePath, treeUri = "")
        } else {
            current.copy(dirPath = "", treeUri = uri.toString())
        }
    }

    LaunchedEffect(connected, host, portNum, pin) {
        if (!connected) return@LaunchedEffect
        var failCount = 0
        while (connected) {
            delay(2000L)
            val res = withContext(Dispatchers.IO) {
                PhoneStreamClient.ping(host, portNum, pin)
            }
            when (res) {
                is PingResult.Ok -> {
                    if (sessionId.isNotBlank() && res.sessionId.isNotBlank() && res.sessionId != sessionId) {
                        forceDisconnected("Disconnected — host restarted or stopped the server.")
                        return@LaunchedEffect
                    }
                    if (res.sessionId.isNotBlank() && sessionId.isBlank()) {
                        sessionId = res.sessionId
                    }
                    failCount = 0
                }
                is PingResult.Failed -> {
                    if (res.unauthorized) {
                        forceDisconnected("Disconnected — host stopped the server.")
                        return@LaunchedEffect
                    }
                    failCount += 1
                    if (failCount >= 2) {
                        forceDisconnected("Disconnected — host stopped the server.")
                        return@LaunchedEffect
                    }
                }
            }
        }
    }

    fun startDirectStream(entry: RemoteEntry) {
        actionEntry = null
        errorMsg = null
        scope.launch {
            val tok = streamToken.ifBlank {
                withContext(Dispatchers.IO) {
                    PhoneStreamClient.getStreamToken(host, portNum, pin)
                }.also { fetched ->
                    if (fetched.isNotBlank()) streamToken = fetched
                }
            }
            if (tok.isBlank()) {
                errorMsg = "Could not start live stream session."
                return@launch
            }
            val url = PhoneStreamClient.buildStreamUrl(host, portNum, entry.path, tok)
            recordAndReport("live", entry.name, entry.size, "Live stream • ${entry.path}")
            val ext = fileExt(entry.name)
            val kind = when (ext) {
                "mp4", "mkv", "webm", "mov", "avi", "m4v", "3gp" -> "video"
                "mp3", "wav", "ogg", "flac", "m4a", "aac", "opus" -> "audio"
                "jpg", "jpeg", "png", "gif", "webp", "bmp" -> "image"
                else -> "external"
            }
            if (kind == "external") {
                PhoneStreamClient.openStreamUrl(context, url, entry.name)
            } else {
                streamPreview = Triple(entry, url, kind)
            }
        }
    }

    DisposableEffect(connected, browseBleGranted) {
        if (!connected) {
            val stopLan = PhoneStreamClient.startDiscovery(context) { list ->
                discovered = list
            }
            val stopBle = if (browseBleGranted) {
                BleTransport.startScanning(context) { peers ->
                    blePeers = peers
                }
            } else {
                {}
            }
            onDispose {
                stopLan()
                stopBle()
            }
        } else {
            onDispose {}
        }
    }

    fun loadDir(targetHost: String, targetPort: Int, targetPin: String, relPath: String, onOk: (() -> Unit)? = null) {
        val myGen = ++connectGen
        busy = true
        errorMsg = null
        scope.launch {
            try {
                val list = withContext(Dispatchers.IO) {
                    PhoneStreamClient.listFiles(targetHost, targetPort, targetPin, relPath)
                }
                if (myGen != connectGen) return@launch
                entries = list
                currentPath = relPath
                onOk?.invoke()
            } catch (e: Exception) {
                if (myGen != connectGen) return@launch
                errorMsg = e.message ?: "Failed loading folder"
                if (!connected) connected = false
            } finally {
                if (myGen == connectGen) {
                    busy = false
                }
            }
        }
    }

    fun connectSecureAndLoad(
        targetHost: String,
        targetPort: Int,
        targetName: String,
        targetPlatform: String,
        expectedTlsFp: String,
        maxAttempts: Int = 1,
        onConnectError: ((Exception) -> Unit)? = null
    ) {
        val myGen = ++connectGen
        host = targetHost
        portStr = targetPort.toString()
        pin = ""
        connectedLabel = targetName
        connectedPlatform = targetPlatform
        connectStatusLabel = "Connecting securely…"
        busy = true
        errorMsg = null
        scope.launch {
            var lastErr: Exception? = null
            for (attempt in 1..maxAttempts.coerceAtLeast(1)) {
                if (myGen != connectGen) return@launch
                try {
                    val sess = withContext(Dispatchers.IO) {
                        PhoneStreamClient.connectSecure(targetHost, targetPort, ownDeviceName(), expectedTlsFp)
                    }
                    val list = withContext(Dispatchers.IO) {
                        PhoneStreamClient.listFiles(targetHost, targetPort, "", "")
                    }
                    val tok = if (sess.streamToken.isNotBlank()) sess.streamToken else withContext(Dispatchers.IO) {
                        PhoneStreamClient.getStreamToken(targetHost, targetPort, "")
                    }
                    val pingRes = withContext(Dispatchers.IO) {
                        PhoneStreamClient.ping(targetHost, targetPort, "")
                    }
                    if (myGen != connectGen) return@launch
                    if (sess.serverName.isNotBlank() && targetName.isBlank()) {
                        connectedLabel = sess.serverName
                    }
                    if (sess.platform.isNotBlank() && targetPlatform.isBlank()) {
                        connectedPlatform = sess.platform
                    }
                    securityBadge = PhoneStreamClient.securityLabel(targetHost, targetPort)
                    streamToken = tok
                    sessionId = if (pingRes is PingResult.Ok) pingRes.sessionId else sess.sessionId
                    entries = list
                    currentPath = ""
                    connected = true
                    busy = false
                    return@launch
                } catch (e: Exception) {
                    lastErr = e
                    if (attempt < maxAttempts && myGen == connectGen) {
                        delay(1200L)
                    }
                }
            }
            if (myGen != connectGen) return@launch
            if (onConnectError != null && lastErr != null) {
                onConnectError(lastErr)
                return@launch
            }
            connected = false
            securityBadge = ""
            errorMsg = lastErr?.message ?: "Could not establish secure connection."
            busy = false
        }
    }

    val handleBrowseBack by rememberUpdatedState<() -> Boolean>({
        when {
            streamPreview != null -> {
                streamPreview = null
                true
            }
            confirmDelete != null -> {
                confirmDelete = null
                true
            }
            localMoveState != null -> {
                localMoveState = null
                true
            }
            moveHostState != null -> {
                moveHostState = null
                true
            }
            moveSystemChoice != null -> {
                moveSystemChoice = null
                true
            }
            actionEntry != null -> {
                actionEntry = null
                true
            }
            connected && currentPath.isNotEmpty() -> {
                val parent = currentPath.substringBeforeLast('/', "")
                loadDir(host, portNum, pin, parent)
                true
            }
            connected -> {
                val h = host
                val p = portNum
                val k = pin
                scope.launch(Dispatchers.IO) { PhoneStreamClient.disconnect(h, p, k) }
                forceDisconnected(null)
                true
            }
            busy -> {
                connectGen += 1L
                busy = false
                errorMsg = null
                true
            }
            else -> false
        }
    })
    DisposableEffect(Unit) {
        onRegisterBackHandler { handleBrowseBack() }
        onDispose { onRegisterBackHandler(null) }
    }

    val uploadPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isEmpty()) return@rememberLauncherForActivityResult
        transferGen += 1L
        val myGen = transferGen
        val flag = AtomicBoolean(false)
        activeCancel = flag
        val h = host
        val p = portNum
        val k = pin
        val destPathSnapshot = currentPath
        val destDisplay = if (destPathSnapshot.isEmpty()) "/" else "/$destPathSnapshot"
        progress = TransferProgressState(true, "${uris.size} file(s)", 1, uris.size, 0, 0, 0.0, null, destLabel = "$hostLbl: $destDisplay")
        scope.launch {
            try {
                val uploaded = withContext(Dispatchers.IO) {
                    PhoneStreamClient.uploadWithProgress(context, h, p, k, destPathSnapshot, uris, flag) { pr ->
                        scope.launch(Dispatchers.Main) {
                            if (transferGen == myGen) progress = pr.copy(destLabel = "$hostLbl: $destDisplay")
                        }
                    }
                }
                if (transferGen == myGen) {
                    transferGen += 1L
                    activeCancel = null
                    progress = null
                }
                uploaded.forEach { u ->
                    recordAndReport("upload", u.name, u.size, "Uploaded to $hostLbl: $destDisplay")
                }
                Toast.makeText(context, "Uploaded ${uploaded.size} file(s)", Toast.LENGTH_SHORT).show()
                if (connected) loadDir(h, p, k, currentPath)
            } catch (_: InterruptedException) {
                Toast.makeText(context, "Upload cancelled", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) {
                errorMsg = e.message ?: "Upload failed"
            } finally {
                if (transferGen == myGen) {
                    transferGen += 1L
                    activeCancel = null
                    progress = null
                }
            }
        }
    }

    fun startDownload(entry: RemoteEntry) {
        actionEntry = null
        transferGen += 1L
        val myGen = transferGen
        val flag = AtomicBoolean(false)
        activeCancel = flag
        val h = host
        val p = portNum
        val k = pin
        val destSetting = downloadDirOrUri
        val destLabel = PhoneStreamClient.folderDisplayLabel(destSetting)
        progress = TransferProgressState(false, entry.name, 1, 1, 0, entry.size, 0.0, null, isMove = false, destLabel = destLabel)
        scope.launch {
            try {
                val savedLabel = withContext(Dispatchers.IO) {
                    val target = PhoneStreamClient.openDownloadTarget(context, destSetting, entry.name)
                    PhoneStreamClient.downloadToTarget(
                        host = h,
                        port = p,
                        pin = k,
                        entry = entry,
                        target = target,
                        fileIndex = 1,
                        totalFiles = 1,
                        isMove = false,
                        cancel = flag
                    ) { pr ->
                        scope.launch(Dispatchers.Main) {
                            if (transferGen == myGen) progress = pr
                        }
                    }
                    target.displayLabel
                }
                if (transferGen == myGen) {
                    transferGen += 1L
                    activeCancel = null
                    progress = null
                }
                recordAndReport("download", entry.name, entry.size, "Saved to ${ownDeviceName()}: $savedLabel")
                Toast.makeText(context, "Saved to $savedLabel", Toast.LENGTH_SHORT).show()
            } catch (_: InterruptedException) {
                Toast.makeText(context, "Download cancelled", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) {
                errorMsg = e.message ?: "Download failed"
            } finally {
                if (transferGen == myGen) {
                    transferGen += 1L
                    activeCancel = null
                    progress = null
                }
            }
        }
    }

    fun startMoveToLocal(item: RemoteEntry, destDirOrUri: String) {
        localMoveState = null
        errorMsg = null
        transferGen += 1L
        val myGen = transferGen
        val flag = AtomicBoolean(false)
        activeCancel = flag
        val h = host
        val p = portNum
        val k = pin
        val selfName = ownDeviceName()
        val destLabel = PhoneStreamClient.folderDisplayLabel(destDirOrUri)
        progress = TransferProgressState(false, item.name, 1, 1, 0, if (item.isDir) 0L else item.size, 0.0, null, isMove = true, destLabel = "$selfName: $destLabel")
        scope.launch {
            try {
                val (finalLabel, totalSize) = withContext(Dispatchers.IO) {
                    if (!item.isDir) {
                        val target = PhoneStreamClient.openDownloadTarget(context, destDirOrUri, item.name)
                        PhoneStreamClient.downloadToTarget(
                            host = h,
                            port = p,
                            pin = k,
                            entry = item,
                            target = target,
                            fileIndex = 1,
                            totalFiles = 1,
                            isMove = true,
                            cancel = flag
                        ) { pr ->
                            scope.launch(Dispatchers.Main) {
                                if (transferGen == myGen) progress = pr.copy(destLabel = "$selfName: ${target.displayLabel}")
                            }
                        }
                        if (flag.get()) throw InterruptedException("Cancelled")
                        PhoneStreamClient.deleteEntry(h, p, k, item.path)
                        target.displayLabel to item.size
                    } else {
                        // Collect all remote files and directories post-order (delete children before parents).
                        val files = ArrayList<Pair<RemoteEntry, String>>() // (entry, relParent)
                        val relDirs = ArrayList<String>()
                        val dirsToDelete = ArrayList<String>()
                        fun walk(remoteDir: String, relPrefix: String) {
                            if (flag.get()) throw InterruptedException("Cancelled")
                            val children = PhoneStreamClient.listFiles(h, p, k, remoteDir)
                            for (child in children) {
                                if (child.isDir) {
                                    val subRel = if (relPrefix.isEmpty()) child.name else "$relPrefix/${child.name}"
                                    relDirs.add(subRel)
                                    walk(child.path, subRel)
                                } else {
                                    files.add(child to relPrefix)
                                }
                            }
                            dirsToDelete.add(remoteDir)
                        }
                        walk(item.path, "")

                        val totalCount = files.size.coerceAtLeast(1)
                        var sumBytes = 0L
                        val directRootPath = if (destDirOrUri.startsWith("content://")) {
                            PhoneStreamClient.resolveTreeUriToPath(Uri.parse(destDirOrUri))
                                ?.takeIf { val f = File(it); (f.exists() || f.mkdirs()) && f.canWrite() }
                        } else if (destDirOrUri.isNotBlank()) {
                            destDirOrUri.takeIf { val f = File(it); (f.exists() || f.mkdirs()) && f.canWrite() }
                        } else {
                            null
                        }

                        val chosenLabel: String
                        if (directRootPath != null || destDirOrUri.isBlank()) {
                            val baseDir = if (directRootPath != null) {
                                File(directRootPath)
                            } else {
                                File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "X-Share").also {
                                    if (!it.exists() && !it.mkdirs()) {
                                        throw RuntimeException("Cannot create Downloads/X-Share. Choose a folder in Move picker.")
                                    }
                                    if (!it.canWrite()) {
                                        throw RuntimeException("Cannot write to Downloads/X-Share. Choose a folder in Move picker.")
                                    }
                                }
                            }
                            val targetRoot = uniqueLocalDir(baseDir, item.name)
                            if (!targetRoot.mkdirs() && !targetRoot.exists()) {
                                throw RuntimeException("Could not create folder '${targetRoot.name}'.")
                            }
                            relDirs.forEach { rel ->
                                val sub = File(targetRoot, rel)
                                if (!sub.exists() && !sub.mkdirs()) {
                                    throw RuntimeException("Could not create subfolder '$rel'.")
                                }
                            }
                            chosenLabel = "${PhoneStreamClient.folderDisplayLabel(baseDir.absolutePath)}/${targetRoot.name}"
                            files.forEachIndexed { idx, (fEntry, relParent) ->
                                if (flag.get()) throw InterruptedException("Cancelled")
                                val parentDir = if (relParent.isEmpty()) targetRoot else File(targetRoot, relParent)
                                val target = PhoneStreamClient.openDownloadTarget(context, parentDir.absolutePath, fEntry.name)
                                PhoneStreamClient.downloadToTarget(
                                    host = h,
                                    port = p,
                                    pin = k,
                                    entry = fEntry,
                                    target = target,
                                    fileIndex = idx + 1,
                                    totalFiles = totalCount,
                                    isMove = true,
                                    cancel = flag
                                ) { pr ->
                                    scope.launch(Dispatchers.Main) {
                                        if (transferGen == myGen) progress = pr.copy(destLabel = "$selfName: $chosenLabel")
                                    }
                                }
                                sumBytes += fEntry.size
                            }
                        } else {
                            val treeUri = Uri.parse(destDirOrUri)
                            val rootDocId = DocumentsContract.getTreeDocumentId(treeUri)
                            val rootUri = DocumentsContract.createDocument(
                                context.contentResolver,
                                DocumentsContract.buildDocumentUriUsingTree(treeUri, rootDocId),
                                DocumentsContract.Document.MIME_TYPE_DIR,
                                item.name
                            ) ?: throw RuntimeException("Could not create folder '${item.name}' in chosen destination.")
                            val docMap = HashMap<String, String>()
                            docMap[""] = DocumentsContract.getDocumentId(rootUri)
                            relDirs.forEach { rel ->
                                val parentRel = rel.substringBeforeLast('/', "")
                                val leaf = rel.substringAfterLast('/')
                                val parentDocId = docMap[parentRel] ?: docMap[""]!!
                                val subUri = DocumentsContract.createDocument(
                                    context.contentResolver,
                                    DocumentsContract.buildDocumentUriUsingTree(treeUri, parentDocId),
                                    DocumentsContract.Document.MIME_TYPE_DIR,
                                    leaf
                                ) ?: throw RuntimeException("Could not create subfolder '$leaf'.")
                                docMap[rel] = DocumentsContract.getDocumentId(subUri)
                            }
                            chosenLabel = "${PhoneStreamClient.folderDisplayLabel(destDirOrUri)}/${item.name}"
                            files.forEachIndexed { idx, (fEntry, relParent) ->
                                if (flag.get()) throw InterruptedException("Cancelled")
                                val parentDocId = docMap[relParent] ?: docMap[""]!!
                                val target = createSafFileInDir(context, treeUri, parentDocId, fEntry.name, chosenLabel)
                                PhoneStreamClient.downloadToTarget(
                                    host = h,
                                    port = p,
                                    pin = k,
                                    entry = fEntry,
                                    target = target,
                                    fileIndex = idx + 1,
                                    totalFiles = totalCount,
                                    isMove = true,
                                    cancel = flag
                                ) { pr ->
                                    scope.launch(Dispatchers.Main) {
                                        if (transferGen == myGen) progress = pr.copy(destLabel = "$selfName: $chosenLabel")
                                    }
                                }
                                sumBytes += fEntry.size
                            }
                        }

                        // Only remove remote files & empty folders after ALL writes succeeded.
                        files.forEach { (fEntry, _) ->
                            PhoneStreamClient.deleteEntry(h, p, k, fEntry.path)
                        }
                        dirsToDelete.forEach { dPath ->
                            PhoneStreamClient.deleteEntry(h, p, k, dPath)
                        }
                        chosenLabel to sumBytes
                    }
                }
                if (transferGen == myGen) {
                    transferGen += 1L
                    activeCancel = null
                    progress = null
                }
                recordAndReport("move", item.name, totalSize, "${item.path} → $selfName: $finalLabel")
                Toast.makeText(context, "Moved to $finalLabel", Toast.LENGTH_SHORT).show()
                if (connected) loadDir(h, p, k, currentPath)
            } catch (_: InterruptedException) {
                Toast.makeText(context, "Move cancelled", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) {
                errorMsg = e.message ?: "Move failed"
            } finally {
                if (transferGen == myGen) {
                    transferGen += 1L
                    activeCancel = null
                    progress = null
                }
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

    AnimatedContent(
        targetState = connected,
        transitionSpec = {
            (fadeIn(tween(240)) + scaleIn(initialScale = 0.96f)) togetherWith
                (fadeOut(tween(180)) + scaleOut(targetScale = 0.96f))
        },
        label = "browse_connected_state"
    ) { isConnectedView ->
    if (!isConnectedView) {
        val reduceMotion = rememberReduceMotion()
        val floatClock = if (!reduceMotion) {
            val floatTrans = rememberInfiniteTransition(label = "device_float")
            floatTrans.animateFloat(
                initialValue = -3f,
                targetValue = 3f,
                animationSpec = infiniteRepeatable(
                    animation = tween(durationMillis = 2200),
                    repeatMode = RepeatMode.Reverse
                ),
                label = "float_y"
            ).value
        } else {
            0f
        }

        val orbitPeers = buildList {
            val seenNames = mutableSetOf<String>()
            discovered.forEach { d ->
                val plat = inferPlatformFromName(d.name, d.platform)
                seenNames.add(d.name.trim().lowercase(Locale.ROOT))
                add(
                    RadarOrbitPeer(
                        id = "lan:${d.host}:${d.port}",
                        name = d.name,
                        platform = plat,
                        isBle = false,
                        selected = host == d.host && portNum == d.port,
                        onClick = { connectSecureAndLoad(d.host, d.port, d.name, plat, d.tlsFp) }
                    )
                )
            }
            blePeers.forEach { bp ->
                if (!seenNames.contains(bp.name.trim().lowercase(Locale.ROOT))) {
                    val plat = inferPlatformFromName(bp.name, bp.platform)
                    add(
                        RadarOrbitPeer(
                            id = "ble:${bp.address}",
                            name = bp.name,
                            platform = plat,
                            isBle = true,
                            onClick = {
                                val wifiReady = HotspotController.isWifiConnected(context) ||
                                    HotspotController.isHotspotEnabled(context)

                                fun startBleHandshake(preferAp: Boolean, allowApRetry: Boolean) {
                                    val myGen = ++connectGen
                                    connectedLabel = bp.name
                                    connectedPlatform = plat
                                    connectStatusLabel = if (preferAp) "Starting Wi-Fi Direct…" else "Handshaking over BLE…"
                                    busy = true
                                    errorMsg = null
                                    BleTransport.requestEncryptedWifiCredentials(
                                        context = context,
                                        deviceAddress = bp.address,
                                        clientName = ownDeviceName(),
                                        preferAp = preferAp,
                                        onCredentials = { creds ->
                                            scope.launch(Dispatchers.Main) {
                                                if (myGen != connectGen) return@launch
                                                val ssid = creds.optString("ssid", "")
                                                val pass = creds.optString("password", "")
                                                val rawIp = creds.optString("host_ip", "").trim()
                                                val ip = if (rawIp == "0.0.0.0" || rawIp == "127.0.0.1") "" else rawIp
                                                val p = creds.optInt("port", 8080)
                                                val fp = creds.optString("tls_fp", "")
                                                if (ssid.isNotBlank()) {
                                                    connectStatusLabel = "Joining Wi-Fi Direct…"
                                                    wifiConnector.connectToHotspot(
                                                        ssid = ssid,
                                                        password = pass,
                                                        onConnected = {
                                                            scope.launch(Dispatchers.Main) {
                                                                if (myGen != connectGen) return@launch
                                                                if (ip.isNotBlank()) {
                                                                    connectSecureAndLoad(ip, p, bp.name, plat, fp, maxAttempts = 8)
                                                                } else {
                                                                    busy = false
                                                                    errorMsg = "Joined '$ssid', but host IP was missing."
                                                                }
                                                            }
                                                        },
                                                        onError = { err ->
                                                            scope.launch(Dispatchers.Main) {
                                                                if (myGen != connectGen) return@launch
                                                                busy = false
                                                                errorMsg = err
                                                            }
                                                        }
                                                    )
                                                } else if (!wifiReady) {
                                                    busy = false
                                                    errorMsg = "${bp.name} could not start a Wi-Fi Direct network automatically. Turn ON Wi-Fi on this phone and connect both devices to the same Wi-Fi/hotspot (4G cannot connect directly)."
                                                } else if (ip.isNotBlank()) {
                                                    connectSecureAndLoad(
                                                        targetHost = ip,
                                                        targetPort = p,
                                                        targetName = bp.name,
                                                        targetPlatform = plat,
                                                        expectedTlsFp = fp,
                                                        maxAttempts = 1,
                                                        onConnectError = { err ->
                                                            if (allowApRetry) {
                                                                startBleHandshake(preferAp = true, allowApRetry = false)
                                                            } else {
                                                                connected = false
                                                                securityBadge = ""
                                                                busy = false
                                                                errorMsg = "Could not reach ${bp.name} over Wi-Fi. Make sure both devices are on the same Wi-Fi/hotspot. (${err.message})"
                                                            }
                                                        }
                                                    )
                                                } else {
                                                    busy = false
                                                    errorMsg = "${bp.name} is not connected to a Wi-Fi or hotspot network yet. Connect both devices to the same Wi-Fi/hotspot and tap again."
                                                }
                                            }
                                        },
                                        onError = { err ->
                                            scope.launch(Dispatchers.Main) {
                                                if (myGen != connectGen) return@launch
                                                busy = false
                                                errorMsg = err
                                            }
                                        }
                                    )
                                }

                                startBleHandshake(preferAp = !wifiReady, allowApRetry = wifiReady)
                            }
                        )
                    )
                }
            }
        }

        Column(
            modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Text("Connect to PC or Android", fontWeight = FontWeight.Bold, fontSize = 18.sp)

            Card(
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    shape = RoundedCornerShape(24.dp),
                    elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(18.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(10.dp)
                    ) {
                        Text("Nearby Device", fontSize = 16.sp, fontWeight = FontWeight.Bold)
                        AnimatedContent(
                            targetState = busy,
                            transitionSpec = { fadeIn(tween(200)) togetherWith fadeOut(tween(160)) },
                            label = "radar_or_wave"
                        ) { isConnecting ->
                            if (isConnecting) {
                                ConnectionWaveBridge(
                                    receiverLabel = connectedLabel.ifBlank { host.ifBlank { "Host" } },
                                    receiverPlatform = connectedPlatform,
                                    statusLabel = connectStatusLabel,
                                    onCancel = {
                                        connectGen += 1L
                                        wifiConnector.disconnect()
                                        busy = false
                                        errorMsg = null
                                    }
                                )
                            } else {
                                Column(
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    verticalArrangement = Arrangement.spacedBy(6.dp)
                                ) {
                                    RadarOrbitStage(
                                        accent = Color(0xFF2563EB),
                                        peers = orbitPeers,
                                        centerIcon = Icons.Rounded.Radar,
                                        interactive = true
                                    )
                                    Text(
                                        if (orbitPeers.isEmpty()) "Scanning…"
                                        else "${orbitPeers.size} nearby",
                                        fontSize = 12.sp,
                                        fontWeight = if (orbitPeers.isEmpty()) FontWeight.Normal else FontWeight.Bold,
                                        color = if (orbitPeers.isEmpty()) MaterialTheme.colorScheme.onSurfaceVariant else Color(0xFF059669)
                                    )
                                }
                            }
                        }

                        if (orbitPeers.size > 6 && !busy) {
                            Column(modifier = Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                orbitPeers.drop(6).forEach { op ->
                                    Card(
                                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.45f)),
                                        shape = RoundedCornerShape(14.dp),
                                        modifier = Modifier.fillMaxWidth().clickable { op.onClick?.invoke() }
                                    ) {
                                        Row(
                                            modifier = Modifier.padding(12.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(10.dp)
                                        ) {
                                            Icon(deviceIcon(op.platform), contentDescription = null, tint = if (op.isBle) Color(0xFF0284C7) else Color(0xFF2563EB))
                                            Text(
                                                if (op.isBle) "${op.name} · BLE" else op.name,
                                                fontWeight = FontWeight.SemiBold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis
                                            )
                                        }
                                    }
                                }
                            }
                        }

                        if (!browseBleGranted) {
                            OutlinedButton(
                                onClick = { browseBlePermLauncher.launch(BleTransport.requiredPermissions()) },
                                shape = RoundedCornerShape(999.dp)
                            ) {
                                Icon(Icons.Rounded.Bluetooth, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(6.dp))
                                Text("Enable Bluetooth Discovery", fontSize = 12.sp)
                            }
                        } else if (browseBleScanError != null) {
                            Text(
                                "BLE scan: $browseBleScanError",
                                fontSize = 11.sp,
                                color = Color(0xFFB45309)
                            )
                        }
                    }
                }

                errorMsg?.let { Text(it, color = Color(0xFFDC2626), fontSize = 13.sp) }
        }
    } else {
        Column(modifier = Modifier.fillMaxSize().padding(horizontal = 16.dp, vertical = 10.dp)) {
            // Connected bar — NO IP, port, or PIN shown!
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.weight(1f)) {
                    Icon(deviceIcon(connectedPlatform), contentDescription = null, tint = Color(0xFF059669))
                    Column {
                        Text(hostLbl, fontWeight = FontWeight.Bold, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                            PulsingStatusDot(color = Color(0xFF10B981), active = true, size = 10.dp)
                            val connText = if (securityBadge.isNotBlank()) "Connected · $securityBadge" else "Connected"
                            Text(connText, fontSize = 11.sp, color = Color(0xFF059669), fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(2.dp), verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = { viewGrid = !viewGrid }) {
                        Icon(if (viewGrid) Icons.Rounded.ViewList else Icons.Rounded.GridView, contentDescription = "Toggle preview layout")
                    }
                    IconButton(onClick = { uploadPicker.launch(arrayOf("*/*")) }) {
                        Icon(Icons.Rounded.Upload, contentDescription = "Upload")
                    }
                    IconButton(onClick = { loadDir(host, portNum, pin, currentPath) }) {
                        Icon(Icons.Rounded.Refresh, contentDescription = "Refresh")
                    }
                    Button(
                        onClick = {
                            val h = host; val p = portNum; val k = pin
                            scope.launch(Dispatchers.IO) { PhoneStreamClient.disconnect(h, p, k) }
                            forceDisconnected(null)
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                        shape = RoundedCornerShape(999.dp),
                        contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp)
                    ) {
                        Text("Disconnect", fontSize = 11.sp, fontWeight = FontWeight.Bold)
                    }
                }
            }

            // Breadcrumbs
            Row(
                modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(vertical = 6.dp),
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
            } else if (viewGrid) {
                LazyVerticalGrid(
                    columns = GridCells.Fixed(2),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.fillMaxSize()
                ) {
                    items(entries, key = { it.path }) { entry ->
                        Card(
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.fillMaxWidth().clickable {
                                if (entry.isDir) {
                                    loadDir(host, portNum, pin, entry.path)
                                } else {
                                    actionEntry = entry
                                }
                            }
                        ) {
                            Column(modifier = Modifier.padding(8.dp)) {
                                EntryPreviewBox(entry, host, portNum, streamToken, large = true)
                                Spacer(Modifier.height(6.dp))
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(entry.name, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                        Text(
                                            if (entry.isDir) "Folder" else formatSize(entry.size),
                                            fontSize = 10.sp,
                                            color = Color(0xFF64748B)
                                        )
                                    }
                                    IconButton(onClick = { actionEntry = entry }, modifier = Modifier.size(32.dp)) {
                                        Icon(Icons.Rounded.MoreVert, contentDescription = "Options", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(entries, key = { it.path }) { entry ->
                        Card(
                            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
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
                                modifier = Modifier.padding(10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(12.dp)
                            ) {
                                EntryPreviewBox(entry, host, portNum, streamToken, large = false)
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(entry.name, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text(
                                        if (entry.isDir) "Folder" else formatSize(entry.size),
                                        fontSize = 12.sp,
                                        color = Color(0xFF64748B)
                                    )
                                }
                                IconButton(onClick = { actionEntry = entry }) {
                                    Icon(Icons.Rounded.MoreVert, contentDescription = "Options", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    }

    // Action Menu Dialog — upper-right X, NO bottom Close/Cancel, NO Copy button
    actionEntry?.let { item ->
        Dialog(onDismissRequest = { actionEntry = null }) {
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surface, shadowElevation = 10.dp) {
                Column(modifier = Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            item.name,
                            fontWeight = FontWeight.Bold,
                            fontSize = 16.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                        IconButton(onClick = { actionEntry = null }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    if (!item.isDir) {
                        Button(
                            onClick = { startDirectStream(item) },
                            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFDC2626), contentColor = Color.White),
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth().height(46.dp)
                        ) {
                            Icon(Icons.Rounded.PlayArrow, contentDescription = null)
                            Spacer(Modifier.width(8.dp))
                            Text("Live", fontWeight = FontWeight.Bold)
                        }
                        Button(
                            onClick = { startDownload(item) },
                            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669), contentColor = Color.White),
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth().height(46.dp)
                        ) {
                            Icon(Icons.Rounded.Download, contentDescription = null)
                            Spacer(Modifier.width(8.dp))
                            Text("Download", fontWeight = FontWeight.Bold)
                        }
                    }
                    Button(
                        onClick = {
                            actionEntry = null
                            moveSystemChoice = item
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFEAB308), contentColor = Color(0xFF0F172A)),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(46.dp)
                    ) {
                        Icon(Icons.Rounded.DriveFileMove, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Move to…", fontWeight = FontWeight.Bold)
                    }
                    OutlinedButton(
                        onClick = {
                            actionEntry = null
                            confirmDelete = item
                        },
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = Color(0xFFDC2626)),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(46.dp)
                    ) {
                        Icon(Icons.Rounded.Delete, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Remove", fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        }
    }

    // Move Step 1: Choose destination system (This Device vs Host Device)
    moveSystemChoice?.let { item ->
        Dialog(onDismissRequest = { moveSystemChoice = null }) {
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surface, shadowElevation = 10.dp) {
                Column(modifier = Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            "Move '${item.name}'",
                            fontWeight = FontWeight.Bold,
                            fontSize = 16.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                        IconButton(onClick = { moveSystemChoice = null }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    Text("Choose which device you want to move this item to:", fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Button(
                        onClick = {
                            moveSystemChoice = null
                            val startDir = if (hasAllFilesAccess) {
                                Environment.getExternalStorageDirectory().absolutePath
                            } else {
                                ""
                            }
                            localMoveState = LocalMovePickerState(item = item, dirPath = startDir, treeUri = "")
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFEAB308), contentColor = Color(0xFF0F172A)),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(48.dp)
                    ) {
                        Icon(Icons.Rounded.Smartphone, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("This Device (${ownDeviceName()})", fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    Button(
                        onClick = {
                            moveSystemChoice = null
                            moveHostState = item to currentPath
                            loadPicker(currentPath, item.path)
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF2563EB), contentColor = Color.White),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(48.dp)
                    ) {
                        Icon(deviceIcon(connectedPlatform), contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Host Device ($hostLbl)", fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }
    }

    // Move Step 2A: Host Device folder picker
    moveHostState?.let { (item, destPath) ->
        Dialog(onDismissRequest = { moveHostState = null }) {
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surface, shadowElevation = 10.dp) {
                Column(modifier = Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            "Move on $hostLbl",
                            fontWeight = FontWeight.Bold,
                            fontSize = 16.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                        IconButton(onClick = { moveHostState = null }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    Row(modifier = Modifier.horizontalScroll(rememberScrollState()), verticalAlignment = Alignment.CenterVertically) {
                        TextButton(onClick = {
                            moveHostState = item to ""
                            loadPicker("", item.path)
                        }) { Text("Root") }
                        val parts = destPath.split("/").filter { it.isNotEmpty() }
                        parts.forEachIndexed { idx, part ->
                            Text("›", color = Color(0xFF94A3B8))
                            TextButton(onClick = {
                                val next = parts.take(idx + 1).joinToString("/")
                                moveHostState = item to next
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
                        Column(modifier = Modifier.heightIn(max = 220.dp).verticalScroll(rememberScrollState())) {
                            pickerFolders.forEach { folder ->
                                Row(
                                    modifier = Modifier.fillMaxWidth().clickable {
                                        moveHostState = item to folder.path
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
                    Button(
                        onClick = {
                            val destDisplay = if (destPath.isEmpty()) "/" else "/$destPath"
                            val h = host; val p = portNum; val k = pin
                            moveHostState = null
                            scope.launch {
                                try {
                                    withContext(Dispatchers.IO) {
                                        PhoneStreamClient.moveOrCopy(h, p, k, item.path, destPath, true)
                                    }
                                    recordAndReport(
                                        "move",
                                        item.name,
                                        if (item.isDir) 0L else item.size,
                                        "Moved on $hostLbl to $destDisplay"
                                    )
                                    Toast.makeText(context, "Moved on $hostLbl", Toast.LENGTH_SHORT).show()
                                    if (connected) loadDir(h, p, k, currentPath)
                                } catch (e: Exception) {
                                    errorMsg = e.message
                                }
                            }
                        },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFEAB308), contentColor = Color(0xFF0F172A)),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(46.dp)
                    ) {
                        Text("Move Here on $hostLbl", fontWeight = FontWeight.Bold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }
    }

    // Move Step 2B: This Device (Android local) folder picker
    localMoveState?.let { lms ->
        val storageRoot = Environment.getExternalStorageDirectory().absolutePath
        val subDirs = remember(lms.dirPath) {
            if (lms.dirPath.isBlank()) {
                emptyList()
            } else {
                try {
                    File(lms.dirPath).listFiles()
                        ?.filter { it.isDirectory && !it.name.startsWith(".") }
                        ?.sortedBy { it.name.lowercase() }
                        ?: emptyList()
                } catch (_: Exception) {
                    emptyList()
                }
            }
        }
        val activeDest = lms.treeUri.ifBlank { lms.dirPath }
        val activeLabel = PhoneStreamClient.folderDisplayLabel(activeDest)

        Dialog(onDismissRequest = { localMoveState = null }) {
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surface, shadowElevation = 10.dp) {
                Column(modifier = Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            "Move to This Device",
                            fontWeight = FontWeight.Bold,
                            fontSize = 16.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                        IconButton(onClick = { localMoveState = null }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("DESTINATION", fontSize = 10.sp, fontWeight = FontWeight.Bold, color = Color(0xFF64748B))
                            Text(activeLabel, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                        OutlinedButton(
                            onClick = { localMoveTreePicker.launch(null) },
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp)
                        ) {
                            Text("Browse…", fontSize = 12.sp)
                        }
                    }
                    if (lms.dirPath.isNotBlank()) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                            val canGoUp = File(lms.dirPath).parentFile != null && lms.dirPath != storageRoot
                            if (canGoUp) {
                                TextButton(onClick = {
                                    val parent = File(lms.dirPath).parentFile?.absolutePath ?: storageRoot
                                    localMoveState = lms.copy(dirPath = parent, treeUri = "")
                                }) {
                                    Icon(Icons.Rounded.ArrowUpward, contentDescription = null, modifier = Modifier.size(16.dp))
                                    Spacer(Modifier.width(4.dp))
                                    Text("Up", fontSize = 12.sp)
                                }
                            }
                            Text(
                                lms.dirPath.removePrefix(storageRoot).ifBlank { "/" },
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                color = Color(0xFF64748B),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                        if (subDirs.isEmpty()) {
                            Text("No subfolders here.", fontSize = 13.sp, color = Color(0xFF64748B))
                        } else {
                            Column(modifier = Modifier.heightIn(max = 220.dp).verticalScroll(rememberScrollState())) {
                                subDirs.forEach { folder ->
                                    Row(
                                        modifier = Modifier.fillMaxWidth().clickable {
                                            localMoveState = lms.copy(dirPath = folder.absolutePath, treeUri = "")
                                        }.padding(vertical = 8.dp, horizontal = 4.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                                    ) {
                                        Icon(Icons.Rounded.Folder, contentDescription = null, tint = Color(0xFFF59E0B))
                                        Text(folder.name, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    }
                                }
                            }
                        }
                    } else if (lms.treeUri.isBlank()) {
                        Text(
                            "Tap Browse… to pick any folder on this phone, or tap Move Here to save into public Downloads/X-Share.",
                            fontSize = 12.sp,
                            color = Color(0xFF64748B)
                        )
                    }
                    Button(
                        onClick = { startMoveToLocal(lms.item, activeDest) },
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFEAB308), contentColor = Color(0xFF0F172A)),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(46.dp)
                    ) {
                        Text("Move Here", fontWeight = FontWeight.Bold)
                    }
                }
            }
        }
    }

    // Delete Confirmation Dialog — upper-right X, NO bottom Cancel button
    confirmDelete?.let { item ->
        Dialog(onDismissRequest = { confirmDelete = null }) {
            Surface(shape = RoundedCornerShape(20.dp), color = MaterialTheme.colorScheme.surface, shadowElevation = 10.dp) {
                Column(modifier = Modifier.fillMaxWidth().padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text("Remove Item", fontWeight = FontWeight.Bold, fontSize = 16.sp)
                        IconButton(onClick = { confirmDelete = null }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    Text("Remove '${item.name}' from $hostLbl?", fontSize = 14.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Button(
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48), contentColor = Color.White),
                        shape = RoundedCornerShape(12.dp),
                        modifier = Modifier.fillMaxWidth().height(46.dp),
                        onClick = {
                            val h = host; val p = portNum; val k = pin
                            confirmDelete = null
                            scope.launch {
                                try {
                                    withContext(Dispatchers.IO) {
                                        PhoneStreamClient.deleteEntry(h, p, k, item.path)
                                    }
                                    Toast.makeText(context, "Removed", Toast.LENGTH_SHORT).show()
                                    if (connected) loadDir(h, p, k, currentPath)
                                } catch (e: Exception) {
                                    errorMsg = e.message
                                }
                            }
                        }
                    ) {
                        Text("Remove", fontWeight = FontWeight.Bold)
                    }
                }
            }
        }
    }

    // Classic Windows File Explorer-style Progress Popup (NO circular spinner, NO bottom Cancel — upper-right X only)
    progress?.let { p ->
        val frac = if (p.totalBytes > 0L) (p.bytes.toFloat() / p.totalBytes.toFloat()).coerceIn(0f, 1f) else null
        val pct = frac?.let { (it * 100f).toInt().coerceIn(0, 100) }
        val titleText = when {
            p.isUpload -> "Uploading (${p.fileIndex}/${p.totalFiles})"
            p.isMove -> "Moving (${p.fileIndex}/${p.totalFiles})"
            else -> "Downloading"
        }
        val speedStr = if (p.speedBps > 0.0) {
            String.format(Locale.US, "%.1f MB/s", p.speedBps / (1024.0 * 1024.0))
        } else {
            "Calculating…"
        }
        val etaStr = p.etaSecs?.let { s ->
            when {
                s <= 0L -> "Almost done"
                s < 60L -> "About $s seconds"
                else -> "About ${s / 60}m ${s % 60}s"
            }
        } ?: "Calculating…"

        Dialog(
            onDismissRequest = { dismissActiveTransfer() },
            properties = DialogProperties(usePlatformDefaultWidth = false)
        ) {
            Surface(
                shape = RoundedCornerShape(8.dp),
                color = MaterialTheme.colorScheme.surface,
                shadowElevation = 12.dp,
                modifier = Modifier.fillMaxWidth(0.92f)
            ) {
                Column(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(MaterialTheme.colorScheme.surfaceVariant)
                            .padding(start = 16.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(titleText, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, color = MaterialTheme.colorScheme.onSurface)
                        IconButton(onClick = { dismissActiveTransfer() }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Cancel", tint = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                    HorizontalDivider(color = Color(0xFFE2E8F0))
                    Column(
                        modifier = Modifier.fillMaxWidth().padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp)
                    ) {
                        Text(
                            if (pct != null) "$pct% complete" else "Working…",
                            fontSize = 20.sp,
                            fontWeight = FontWeight.Bold,
                            color = MaterialTheme.colorScheme.onSurface
                        )
                        Text(
                            p.fileName,
                            fontSize = 13.sp,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        if (p.destLabel.isNotBlank()) {
                            Text(
                                "To: ${p.destLabel}",
                                fontSize = 11.sp,
                                color = Color(0xFF64748B),
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                        }
                        if (frac != null) {
                            LinearProgressIndicator(
                                progress = { frac },
                                color = Color(0xFF06B025),
                                trackColor = Color(0xFFE5E7EB),
                                modifier = Modifier.fillMaxWidth().height(14.dp).clip(RoundedCornerShape(2.dp))
                            )
                        } else {
                            LinearProgressIndicator(
                                color = Color(0xFF06B025),
                                trackColor = Color(0xFFE5E7EB),
                                modifier = Modifier.fillMaxWidth().height(14.dp).clip(RoundedCornerShape(2.dp))
                            )
                        }
                        Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                                Text("Speed:", fontSize = 12.sp, color = Color(0xFF64748B))
                                Text(speedStr, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurface)
                            }
                            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                                Text("Time remaining:", fontSize = 12.sp, color = Color(0xFF64748B))
                                Text(etaStr, fontSize = 12.sp, fontWeight = FontWeight.SemiBold, fontFamily = FontFamily.Monospace, color = MaterialTheme.colorScheme.onSurface)
                            }
                            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                                Text("Transferred:", fontSize = 12.sp, color = Color(0xFF64748B))
                                Text(
                                    "${formatSize(p.bytes)}${if (p.totalBytes > 0L) " of ${formatSize(p.totalBytes)}" else ""}",
                                    fontSize = 12.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    // Direct zero-copy Live stream dialog (VideoView / Audio / in-memory Image) — upper-right X only
    streamPreview?.let { (entry, url, kind) ->
        var buffering by remember(url) { mutableStateOf(true) }
        var streamError by remember(url) { mutableStateOf<String?>(null) }
        var imageBmp by remember(url) { mutableStateOf<Bitmap?>(null) }

        LaunchedEffect(url, kind) {
            if (kind == "image") {
                buffering = true
                val loaded = withContext(Dispatchers.IO) {
                    PhoneStreamClient.loadImageThumbnail(url, 1600)
                }
                if (loaded != null) {
                    imageBmp = loaded
                } else {
                    streamError = "Could not load image inline. Use External Player below."
                }
                buffering = false
            }
        }

        Dialog(
            onDismissRequest = { streamPreview = null },
            properties = DialogProperties(usePlatformDefaultWidth = false)
        ) {
            Surface(
                shape = RoundedCornerShape(24.dp),
                color = Color(0xFF0F172A),
                modifier = Modifier
                    .fillMaxWidth(0.95f)
                    .wrapContentHeight()
            ) {
                Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                entry.name,
                                color = Color.White,
                                fontWeight = FontWeight.Bold,
                                fontSize = 14.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis
                            )
                            Text(
                                "Live stream · No download or cache copy",
                                color = Color(0xFFF87171),
                                fontSize = 11.sp
                            )
                        }
                        IconButton(onClick = { streamPreview = null }) {
                            Icon(Icons.Rounded.Close, contentDescription = "Close", tint = Color.White)
                        }
                    }

                    Box(
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(if (kind == "audio") 180.dp else 300.dp)
                            .clip(RoundedCornerShape(16.dp))
                            .background(Color.Black),
                        contentAlignment = Alignment.Center
                    ) {
                        if (streamError != null) {
                            Column(
                                modifier = Modifier.padding(16.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(10.dp)
                            ) {
                                Text(streamError ?: "", color = Color(0xFFE2E8F0), fontSize = 13.sp)
                                Button(onClick = { PhoneStreamClient.openStreamUrl(context, url, entry.name) }) {
                                    Icon(Icons.Rounded.OpenInNew, contentDescription = null)
                                    Spacer(Modifier.width(6.dp))
                                    Text("Open in External Player")
                                }
                            }
                        } else if (kind == "image") {
                            val bmp = imageBmp
                            if (bmp != null) {
                                Image(
                                    bitmap = bmp.asImageBitmap(),
                                    contentDescription = entry.name,
                                    contentScale = ContentScale.Fit,
                                    modifier = Modifier.fillMaxSize()
                                )
                            } else if (buffering) {
                                CircularProgressIndicator(color = Color.White)
                            }
                        } else {
                            var videoRef by remember(url) { mutableStateOf<VideoView?>(null) }
                            DisposableEffect(url) {
                                onDispose {
                                    try {
                                        videoRef?.stopPlayback()
                                    } catch (_: Exception) {
                                    }
                                }
                            }
                            AndroidView(
                                factory = { ctx ->
                                    VideoView(ctx).apply {
                                        val mc = MediaController(ctx)
                                        mc.setAnchorView(this)
                                        setMediaController(mc)
                                        setOnPreparedListener { mp ->
                                            buffering = false
                                            mp.isLooping = false
                                            start()
                                        }
                                        setOnErrorListener { _, _, _ ->
                                            buffering = false
                                            streamError = "This format cannot play inline. Use External Player below (streams directly without downloading)."
                                            true
                                        }
                                        setVideoURI(Uri.parse(url))
                                        videoRef = this
                                    }
                                },
                                modifier = Modifier.fillMaxSize()
                            )
                            if (buffering) {
                                CircularProgressIndicator(color = Color.White)
                            }
                        }
                    }

                    Button(
                        onClick = { PhoneStreamClient.openStreamUrl(context, url, entry.name) },
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.OpenInNew, contentDescription = null)
                        Spacer(Modifier.width(6.dp))
                        Text("External Player")
                    }
                }
            }
        }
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
        PolicySection("Security & Consent", "Local file access uses short-lived stream tokens over local Wi-Fi or hotspot with no PIN required for quick device-to-device sharing. The local address is hidden automatically once a device connects. Use only on trusted Wi-Fi or your personal hotspot.")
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
    Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface), shape = RoundedCornerShape(18.dp), modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(title, fontWeight = FontWeight.Bold, fontSize = 14.sp)
            Text(body, fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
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
                color = if (large) Color(0xFF2563EB) else MaterialTheme.colorScheme.onSurface
            )
        }
        IconButton(onClick = onCopy) {
            Icon(Icons.Rounded.ContentCopy, contentDescription = "Copy $label", tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
internal fun HotspotReminderDialog(
    onDismiss: () -> Unit,
    onOpenSettings: () -> Unit,
    onContinue: () -> Unit
) {
    Dialog(onDismissRequest = onDismiss) {
        Surface(
            shape = RoundedCornerShape(24.dp),
            color = MaterialTheme.colorScheme.surface,
            tonalElevation = 6.dp,
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        modifier = Modifier.weight(1f)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(40.dp)
                                .background(Color(0xFFF59E0B).copy(alpha = 0.16f), CircleShape),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(
                                Icons.Rounded.WifiTethering,
                                contentDescription = null,
                                tint = Color(0xFFD97706),
                                modifier = Modifier.size(22.dp)
                            )
                        }
                        Text(
                            "Turn On Mobile Hotspot",
                            fontSize = 17.sp,
                            fontWeight = FontWeight.Bold
                        )
                    }
                    IconButton(onClick = onDismiss) {
                        Icon(Icons.Rounded.Close, contentDescription = "Close")
                    }
                }
                Text(
                    "Your mobile hotspot appears to be OFF. Turn it on in Settings, connect your other device to it, then tap Continue to start offline sharing.",
                    fontSize = 13.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
                OutlinedButton(
                    onClick = onOpenSettings,
                    shape = RoundedCornerShape(999.dp),
                    modifier = Modifier.fillMaxWidth().height(46.dp)
                ) {
                    Icon(Icons.Rounded.Settings, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(8.dp))
                    Text("Open Hotspot Settings", fontWeight = FontWeight.SemiBold)
                }
                Button(
                    onClick = onContinue,
                    shape = RoundedCornerShape(999.dp),
                    colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
                    modifier = Modifier.fillMaxWidth().height(48.dp)
                ) {
                    Text("Continue", fontWeight = FontWeight.Bold, color = Color.White)
                }
            }
        }
    }
}

internal fun formatSize(bytes: Long): String {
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

internal fun copyText(context: Context, label: String, text: String) {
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
