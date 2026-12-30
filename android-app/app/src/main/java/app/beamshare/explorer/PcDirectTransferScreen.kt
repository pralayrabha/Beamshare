package app.beamshare.explorer

import android.Manifest
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ArrowBack
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Computer
import androidx.compose.material.icons.rounded.ContentCopy
import androidx.compose.material.icons.rounded.Delete
import androidx.compose.material.icons.rounded.ExpandLess
import androidx.compose.material.icons.rounded.ExpandMore
import androidx.compose.material.icons.rounded.Folder
import androidx.compose.material.icons.rounded.FolderOpen
import androidx.compose.material.icons.rounded.Info
import androidx.compose.material.icons.rounded.InsertDriveFile
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Shield
import androidx.compose.material.icons.rounded.Stop
import androidx.compose.material.icons.rounded.Storage
import androidx.compose.material.icons.rounded.Wifi
import androidx.compose.material.icons.rounded.WifiTethering
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.Locale
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

private enum class PcDirectStep { SELECT_SOURCE, CHOOSE_MODE }
private enum class PcDirectView { SELECT_SOURCE, CHOOSE_MODE, WAITING, ACTIVE_TRANSFER, COMPLETED }

@Composable
internal fun PcDirectTransferScreen(
    hasAllFilesAccess: Boolean,
    onRequestAllFilesAccess: () -> Unit
) {
    val context = LocalContext.current
    val st by PcDirectService.state.collectAsState()

    var shareKind by remember { mutableStateOf(st.shareKind.ifBlank { "files" }) } // "files" | "folder" | "storage"
    var selectedFiles by remember { mutableStateOf<List<DirectSelectedFile>>(emptyList()) }
    var selectedFolderUri by remember { mutableStateOf("") }
    var selectedFolderPath by remember { mutableStateOf("") }
    var selectedFolderLabel by remember { mutableStateOf("") }

    var bufferMb by remember { mutableIntStateOf(st.bufferSizeMb.coerceIn(1, 4)) }
    var chosenMode by remember { mutableStateOf(st.mode.ifBlank { "hotspot" }) }
    var step by remember { mutableStateOf(PcDirectStep.SELECT_SOURCE) }
    var starting by remember { mutableStateOf(false) }
    var awaitingReset by remember { mutableStateOf(false) }
    var clearAfterReset by remember { mutableStateOf(false) }

    val storageRootPath = remember {
        Environment.getExternalStorageDirectory()?.absolutePath?.ifBlank { "/storage/emulated/0" }
            ?: "/storage/emulated/0"
    }

    LaunchedEffect(st.running, st.error, st.cancelled, st.completed) {
        if (st.running || st.error != null || st.cancelled || st.completed) {
            starting = false
        }
        if (awaitingReset && !st.running) {
            PcDirectService.resetTerminalState()
            if (clearAfterReset) {
                selectedFiles = emptyList()
                selectedFolderUri = ""
                selectedFolderPath = ""
                selectedFolderLabel = ""
            }
            step = PcDirectStep.SELECT_SOURCE
            awaitingReset = false
            clearAfterReset = false
        }
    }

    val stopSharing: (resetAfter: Boolean, clearSelection: Boolean) -> Unit = { resetAfter, clearSelection ->
        starting = false
        if (resetAfter) {
            clearAfterReset = clearSelection
            if (!st.running) {
                PcDirectService.resetTerminalState()
                if (clearSelection) {
                    selectedFiles = emptyList()
                    selectedFolderUri = ""
                    selectedFolderPath = ""
                    selectedFolderLabel = ""
                }
                step = PcDirectStep.SELECT_SOURCE
            } else {
                awaitingReset = true
            }
        }
        try {
            val intent = Intent(context, PcDirectService::class.java).apply {
                action = PcDirectService.ACTION_STOP
            }
            context.startService(intent)
        } catch (_: Throwable) {
            if (resetAfter) {
                PcDirectService.resetTerminalState()
                if (clearSelection) {
                    selectedFiles = emptyList()
                    selectedFolderUri = ""
                    selectedFolderPath = ""
                    selectedFolderLabel = ""
                }
                step = PcDirectStep.SELECT_SOURCE
                awaitingReset = false
                clearAfterReset = false
            }
        }
    }

    val canProceed = when (shareKind) {
        "files" -> selectedFiles.isNotEmpty()
        "folder" -> selectedFolderPath.isNotBlank() || selectedFolderUri.isNotBlank()
        "storage" -> hasAllFilesAccess
        else -> false
    }

    val sourceSummary = when (shareKind) {
        "folder" -> "Folder: ${selectedFolderLabel.ifBlank { "Selected Folder" }}"
        "storage" -> "Entire Internal Storage ($storageRootPath)"
        else -> "${selectedFiles.size} file(s) • ${formatSize(selectedFiles.sumOf { it.size })}"
    }

    val view = when {
        st.completed && st.shareKind == "files" -> PcDirectView.COMPLETED
        st.running && (st.activeStreams > 0 || (st.shareKind == "files" && st.bytesTransferred > 0L)) ->
            PcDirectView.ACTIVE_TRANSFER
        st.running -> PcDirectView.WAITING
        step == PcDirectStep.CHOOSE_MODE -> PcDirectView.CHOOSE_MODE
        else -> PcDirectView.SELECT_SOURCE
    }

    val startServiceWithCurrentConfig: () -> Unit = {
        val intent = Intent(context, PcDirectService::class.java).apply {
            action = PcDirectService.ACTION_START
            putExtra(PcDirectService.EXTRA_MODE, chosenMode)
            putExtra(PcDirectService.EXTRA_SHARE_KIND, shareKind)
            putExtra(PcDirectService.EXTRA_BUFFER_MB, bufferMb.coerceIn(1, 4))
            when (shareKind) {
                "storage" -> {
                    putExtra(PcDirectService.EXTRA_ROOT_PATH, storageRootPath)
                    putExtra(PcDirectService.EXTRA_ROOT_LABEL, "Internal Storage")
                }
                "folder" -> {
                    if (selectedFolderPath.isNotBlank()) {
                        putExtra(PcDirectService.EXTRA_ROOT_PATH, selectedFolderPath)
                    } else {
                        putExtra(PcDirectService.EXTRA_TREE_URI, selectedFolderUri)
                    }
                    putExtra(
                        PcDirectService.EXTRA_ROOT_LABEL,
                        selectedFolderLabel.ifBlank { "Shared Folder" }
                    )
                }
                else -> {
                    val arr = JSONArray()
                    selectedFiles.forEach { f ->
                        arr.put(
                            JSONObject()
                                .put("id", f.id)
                                .put("name", f.name)
                                .put("uri", f.uri)
                                .put("size", f.size)
                                .put("mime_type", f.mimeType)
                                .put("modified_unix", f.modifiedUnix)
                        )
                    }
                    putExtra(PcDirectService.EXTRA_FILES_JSON, arr.toString())
                    putExtra(PcDirectService.EXTRA_ROOT_LABEL, "Selected Files")
                }
            }
        }
        starting = true
        try {
            ContextCompat.startForegroundService(context, intent)
        } catch (e: Throwable) {
            starting = false
            Toast.makeText(context, "Could not start transfer service: ${e.message}", Toast.LENGTH_LONG).show()
        }
    }

    val filePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNotEmpty()) {
            val existing = selectedFiles.map { it.uri }.toHashSet()
            val added = uris.mapNotNull { uri ->
                if (existing.contains(uri.toString())) return@mapNotNull null
                try {
                    context.contentResolver.takePersistableUriPermission(
                        uri,
                        Intent.FLAG_GRANT_READ_URI_PERMISSION
                    )
                } catch (_: Throwable) {
                }
                queryDirectSelectedFile(context, uri, selectedFiles.size)
            }
            if (added.isNotEmpty()) {
                selectedFiles = selectedFiles + added
            }
        }
    }

    val folderPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) {
            try {
                context.contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            } catch (_: Throwable) {
            }
            val direct = PhoneStreamClient.resolveTreeUriToPath(uri)
            val usablePath = direct?.takeIf { path ->
                val f = File(path)
                f.isDirectory && f.canRead()
            }.orEmpty()
            selectedFolderUri = uri.toString()
            selectedFolderPath = usablePath
            selectedFolderLabel = if (usablePath.isNotBlank()) {
                File(usablePath).name.ifBlank { PhoneStreamClient.folderDisplayLabel(usablePath) }
            } else {
                extractTreeDisplayName(uri)
            }
            shareKind = "folder"
        }
    }

    AnimatedContent(
        targetState = view,
        transitionSpec = {
            (fadeIn(tween(240)) + scaleIn(initialScale = 0.96f)) togetherWith
                (fadeOut(tween(170)) + scaleOut(targetScale = 0.96f))
        },
        label = "pc_direct_view"
    ) { activeView ->
        when (activeView) {
            PcDirectView.SELECT_SOURCE -> SendToPcScreen(
                shareKind = shareKind,
                onSelectShareKind = { shareKind = it },
                selectedFiles = selectedFiles,
                selectedFolderLabel = selectedFolderLabel,
                selectedFolderPath = selectedFolderPath,
                selectedFolderUri = selectedFolderUri,
                storageRootPath = storageRootPath,
                hasAllFilesAccess = hasAllFilesAccess,
                onRequestAllFilesAccess = onRequestAllFilesAccess,
                bufferMb = bufferMb,
                errorBanner = st.error,
                canProceed = canProceed,
                onPickFiles = { filePicker.launch(arrayOf("*/*")) },
                onPickFolder = { folderPicker.launch(null) },
                onClearFolder = {
                    selectedFolderUri = ""
                    selectedFolderPath = ""
                    selectedFolderLabel = ""
                },
                onRemoveFile = { id -> selectedFiles = selectedFiles.filterNot { it.id == id } },
                onClearFiles = { selectedFiles = emptyList() },
                onChangeBufferMb = { bufferMb = it.coerceIn(1, 4) },
                onContinue = {
                    if (!canProceed) {
                        val msg = when (shareKind) {
                            "folder" -> "Choose a folder first"
                            "storage" -> "Grant All Files Access first"
                            else -> "Select at least one file first"
                        }
                        Toast.makeText(context, msg, Toast.LENGTH_SHORT).show()
                    } else {
                        PcDirectService.resetTerminalState()
                        step = PcDirectStep.CHOOSE_MODE
                    }
                }
            )

            PcDirectView.CHOOSE_MODE -> ConnectionModeScreen(
                sourceSummary = sourceSummary,
                shareKind = shareKind,
                chosenMode = chosenMode,
                bufferMb = bufferMb,
                starting = starting,
                errorBanner = st.error,
                onBack = {
                    if (starting) stopSharing(false, false)
                    step = PcDirectStep.SELECT_SOURCE
                },
                onSelectMode = { chosenMode = it },
                onStartApproved = startServiceWithCurrentConfig,
                onCancelStarting = { stopSharing(false, false) }
            )

            PcDirectView.WAITING -> WaitingForWindowsScreen(
                state = st,
                onStop = { stopSharing(false, false) },
                onChangeSource = { stopSharing(true, false) }
            )

            PcDirectView.ACTIVE_TRANSFER -> ActiveTransferScreen(
                state = st,
                onCancel = { stopSharing(false, false) }
            )

            PcDirectView.COMPLETED -> CompletedTransferScreen(
                state = st,
                onSendMore = { stopSharing(true, true) },
                onDone = { stopSharing(true, false) }
            )
        }
    }
}

@Composable
private fun SendToPcScreen(
    shareKind: String,
    onSelectShareKind: (String) -> Unit,
    selectedFiles: List<DirectSelectedFile>,
    selectedFolderLabel: String,
    selectedFolderPath: String,
    selectedFolderUri: String,
    storageRootPath: String,
    hasAllFilesAccess: Boolean,
    onRequestAllFilesAccess: () -> Unit,
    bufferMb: Int,
    errorBanner: String?,
    canProceed: Boolean,
    onPickFiles: () -> Unit,
    onPickFolder: () -> Unit,
    onClearFolder: () -> Unit,
    onRemoveFile: (String) -> Unit,
    onClearFiles: () -> Unit,
    onChangeBufferMb: (Int) -> Unit,
    onContinue: () -> Unit
) {
    var showSmbNote by remember { mutableStateOf(false) }
    val totalSize = remember(selectedFiles) { selectedFiles.sumOf { it.size } }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(22.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(modifier = Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(46.dp)
                            .background(Color(0xFF059669).copy(alpha = 0.14f), RoundedCornerShape(14.dp)),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(Icons.Rounded.Computer, contentDescription = null, tint = Color(0xFF059669), modifier = Modifier.size(26.dp))
                    }
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Send to Windows PC", fontSize = 18.sp, fontWeight = FontWeight.Bold)
                        Text(
                            "Zero-install read-only drive via Windows File Explorer or browser",
                            fontSize = 12.sp,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                }
                Text(
                    "Share specific files, a folder tree, or your entire internal storage over local Wi-Fi or hotspot with unique session credentials.",
                    fontSize = 12.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
            }
        }

        // 3-way scope selector: Files | Folder | Storage
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
            listOf(
                Triple("files", "Files", Icons.Rounded.InsertDriveFile),
                Triple("folder", "Folder", Icons.Rounded.Folder),
                Triple("storage", "Storage", Icons.Rounded.Storage)
            ).forEach { (id, label, icon) ->
                val selected = shareKind == id
                FilterChip(
                    selected = selected,
                    onClick = { onSelectShareKind(id) },
                    leadingIcon = { Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp)) },
                    label = { Text(label, fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium, maxLines = 1) },
                    modifier = Modifier.weight(1f)
                )
            }
        }

        errorBanner?.takeIf { it.isNotBlank() }?.let { err ->
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFFEE2E2)),
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(err, modifier = Modifier.padding(14.dp), fontSize = 13.sp, color = Color(0xFF991B1B))
            }
        }

        when (shareKind) {
            "files" -> {
                OutlinedButton(
                    onClick = onPickFiles,
                    modifier = Modifier.fillMaxWidth().height(52.dp),
                    shape = RoundedCornerShape(999.dp)
                ) {
                    Icon(Icons.Rounded.FolderOpen, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text(
                        if (selectedFiles.isEmpty()) "Select Files to Share" else "Add More Files",
                        fontWeight = FontWeight.Bold
                    )
                }

                Card(
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    shape = RoundedCornerShape(20.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Column {
                                Text("Selected Files (${selectedFiles.size})", fontWeight = FontWeight.Bold, fontSize = 15.sp)
                                Text(
                                    "Total size: ${formatSize(totalSize)}",
                                    fontSize = 12.sp,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant
                                )
                            }
                            if (selectedFiles.isNotEmpty()) {
                                TextButton(onClick = onClearFiles) {
                                    Text("Clear", color = Color(0xFFE11D48), fontSize = 12.sp)
                                }
                            }
                        }

                        if (selectedFiles.isEmpty()) {
                            Text(
                                "Uses Android Storage Access Framework — no All Files Access needed. Only selected files are shared.",
                                fontSize = 12.sp,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        } else {
                            selectedFiles.forEach { file ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .background(MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f), RoundedCornerShape(14.dp))
                                        .padding(horizontal = 12.dp, vertical = 10.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                                ) {
                                    Icon(
                                        Icons.Rounded.InsertDriveFile,
                                        contentDescription = null,
                                        tint = MaterialTheme.colorScheme.primary,
                                        modifier = Modifier.size(22.dp)
                                    )
                                    Column(modifier = Modifier.weight(1f)) {
                                        Text(
                                            file.name,
                                            fontSize = 13.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis
                                        )
                                        Text(
                                            "${formatSize(file.size)} • ${file.mimeType.ifBlank { "file" }}",
                                            fontSize = 11.sp,
                                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis
                                        )
                                    }
                                    IconButton(onClick = { onRemoveFile(file.id) }, modifier = Modifier.size(32.dp)) {
                                        Icon(Icons.Rounded.Delete, contentDescription = "Remove", tint = Color(0xFFE11D48), modifier = Modifier.size(18.dp))
                                    }
                                }
                            }
                        }
                    }
                }
            }

            "folder" -> {
                OutlinedButton(
                    onClick = onPickFolder,
                    modifier = Modifier.fillMaxWidth().height(52.dp),
                    shape = RoundedCornerShape(999.dp)
                ) {
                    Icon(Icons.Rounded.FolderOpen, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text(
                        if (selectedFolderUri.isBlank() && selectedFolderPath.isBlank()) "Choose Folder to Share" else "Change Folder",
                        fontWeight = FontWeight.Bold
                    )
                }

                Card(
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    shape = RoundedCornerShape(20.dp),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text("Shared Folder", fontWeight = FontWeight.Bold, fontSize = 15.sp)
                            if (selectedFolderUri.isNotBlank() || selectedFolderPath.isNotBlank()) {
                                TextButton(onClick = onClearFolder) {
                                    Text("Clear", color = Color(0xFFE11D48), fontSize = 12.sp)
                                }
                            }
                        }

                        if (selectedFolderUri.isBlank() && selectedFolderPath.isBlank()) {
                            Text(
                                "Pick any folder (e.g. DCIM, Movies, Documents, or SD card). Windows Explorer and browsers can browse subfolders lazily — no All Files Access needed.",
                                fontSize = 12.sp,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        } else {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .background(MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f), RoundedCornerShape(14.dp))
                                    .padding(12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(10.dp)
                            ) {
                                Icon(Icons.Rounded.Folder, contentDescription = null, tint = Color(0xFFD97706), modifier = Modifier.size(28.dp))
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(selectedFolderLabel.ifBlank { "Selected Folder" }, fontWeight = FontWeight.Bold, fontSize = 14.sp)
                                    Text(
                                        if (selectedFolderPath.isNotBlank()) "Direct fast path: $selectedFolderPath"
                                        else "SAF DocumentTree mode (read-only)",
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                        maxLines = 2,
                                        overflow = TextOverflow.Ellipsis
                                    )
                                }
                            }
                            Text(
                                "The folder stays mounted and browsable until you tap Stop Sharing or the 30-minute session expires.",
                                fontSize = 11.sp,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                    }
                }
            }

            else -> {
                if (!hasAllFilesAccess) {
                    Card(
                        colors = CardDefaults.cardColors(containerColor = Color(0xFFFEF3C7)),
                        shape = RoundedCornerShape(20.dp),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Icon(Icons.Rounded.Storage, contentDescription = null, tint = Color(0xFF92400E))
                                Text("All Files Access Required", fontWeight = FontWeight.Bold, color = Color(0xFF92400E))
                            }
                            Text(
                                "To browse your entire internal storage ($storageRootPath) from Windows File Explorer, grant All Files Access. Or switch to Files/Folder mode above without this permission.",
                                fontSize = 12.sp,
                                color = Color(0xFF78350F)
                            )
                            Button(onClick = onRequestAllFilesAccess, shape = RoundedCornerShape(999.dp)) {
                                Text("Open Settings", fontWeight = FontWeight.Bold)
                            }
                        }
                    }
                } else {
                    Card(
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                        shape = RoundedCornerShape(20.dp),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                Box(
                                    modifier = Modifier
                                        .size(44.dp)
                                        .background(Color(0xFF059669).copy(alpha = 0.14f), RoundedCornerShape(12.dp)),
                                    contentAlignment = Alignment.Center
                                ) {
                                    Icon(Icons.Rounded.Storage, contentDescription = null, tint = Color(0xFF059669))
                                }
                                Column(modifier = Modifier.weight(1f)) {
                                    Text("Entire Internal Storage", fontWeight = FontWeight.Bold, fontSize = 15.sp)
                                    Text(
                                        storageRootPath,
                                        fontSize = 12.sp,
                                        fontFamily = FontFamily.Monospace,
                                        color = Color(0xFF059669)
                                    )
                                }
                                Icon(Icons.Rounded.CheckCircle, contentDescription = "Ready", tint = Color(0xFF059669))
                            }
                            Text(
                                "Strictly read-only with symlink-escape & path-traversal protection, private LAN IP filtering, Digest Auth, and automatic credential revocation when stopped.",
                                fontSize = 12.sp,
                                color = MaterialTheme.colorScheme.onSurfaceVariant
                            )
                        }
                    }
                }
            }
        }

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(20.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Streaming Buffer Size", fontWeight = FontWeight.Bold, fontSize = 14.sp)
                Text(
                    "Reusable Rust I/O buffer pool per stream (no artificial speed cap; up to 500 MB/s engine target).",
                    fontSize = 11.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    listOf(1, 2, 4).forEach { mb ->
                        FilterChip(
                            selected = bufferMb == mb,
                            onClick = { onChangeBufferMb(mb) },
                            label = { Text("$mb MiB", fontWeight = if (bufferMb == mb) FontWeight.Bold else FontWeight.Normal) },
                            modifier = Modifier.weight(1f)
                        )
                    }
                }
            }
        }

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(18.dp),
            modifier = Modifier.fillMaxWidth().clickable { showSmbNote = !showSmbNote }
        ) {
            Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Icon(Icons.Rounded.Info, contentDescription = null, tint = Color(0xFF0284C7), modifier = Modifier.size(18.dp))
                        Text("Why WebDAV instead of SMB (port 445)?", fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
                    }
                    Icon(
                        if (showSmbNote) Icons.Rounded.ExpandLess else Icons.Rounded.ExpandMore,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp)
                    )
                }
                AnimatedVisibility(visible = showSmbNote) {
                    Text(
                        "Unrooted Android apps cannot bind privileged TCP port 445 required by Windows SMB2/SMB3 Explorer browsing. PC Direct Transfer serves authenticated read-only WebDAV (works in File Explorer via Add a Network Location) plus a built-in HTTP browser explorer with no file-size limit.",
                        fontSize = 12.sp,
                        color = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                }
            }
        }

        val buttonLabel = when (shareKind) {
            "folder" -> "Share Folder to Windows"
            "storage" -> "Share Storage to Windows"
            else -> if (selectedFiles.isEmpty()) "Send to Windows" else "Send to Windows (${selectedFiles.size})"
        }
        Button(
            onClick = onContinue,
            enabled = canProceed,
            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
            modifier = Modifier.fillMaxWidth().height(54.dp),
            shape = RoundedCornerShape(999.dp)
        ) {
            Icon(Icons.Rounded.Computer, contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text(buttonLabel, fontWeight = FontWeight.Bold, fontSize = 15.sp)
        }
    }
}

@Composable
private fun ConnectionModeScreen(
    sourceSummary: String,
    shareKind: String,
    chosenMode: String,
    bufferMb: Int,
    starting: Boolean,
    errorBanner: String?,
    onBack: () -> Unit,
    onSelectMode: (String) -> Unit,
    onStartApproved: () -> Unit,
    onCancelStarting: () -> Unit
) {
    val context = LocalContext.current
    var wifiIp by remember { mutableStateOf(HotspotController.detectWifiIpv4()) }
    var wifiConnected by remember { mutableStateOf(HotspotController.isWifiConnected(context)) }
    var hasHotspotPerm by remember { mutableStateOf(HotspotController.hasHotspotPermission(context)) }

    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { _ ->
        hasHotspotPerm = HotspotController.hasHotspotPermission(context)
        if (chosenMode == "hotspot" && hasHotspotPerm) {
            onStartApproved()
        } else if (chosenMode == "hotspot") {
            Toast.makeText(
                context,
                "Location / Nearby Wi-Fi permission is required to start Android Hotspot.",
                Toast.LENGTH_LONG
            ).show()
        }
    }

    val notificationLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { _ ->
        onStartApproved()
    }

    val requestAndStart: () -> Unit = {
        val permsToAsk = ArrayList<String>()
        if (chosenMode == "hotspot" && !HotspotController.hasHotspotPermission(context)) {
            permsToAsk.addAll(HotspotController.requiredHotspotPermissions())
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            permsToAsk.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (chosenMode == "hotspot" && !HotspotController.hasHotspotPermission(context)) {
            permLauncher.launch(permsToAsk.distinct().toTypedArray())
        } else if (chosenMode == "wifi" && !wifiConnected && wifiIp.isNullOrBlank()) {
            Toast.makeText(
                context,
                "Connect to Wi-Fi first or switch to Android Hotspot mode.",
                Toast.LENGTH_LONG
            ).show()
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            notificationLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        } else {
            onStartApproved()
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            IconButton(onClick = onBack) {
                Icon(Icons.Rounded.ArrowBack, contentDescription = "Back")
            }
            Column(modifier = Modifier.weight(1f)) {
                Text("Choose Connection Mode", fontWeight = FontWeight.Bold, fontSize = 18.sp)
                Text(
                    "$sourceSummary • $bufferMb MiB buffer",
                    fontSize = 12.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
            IconButton(onClick = {
                wifiIp = HotspotController.detectWifiIpv4()
                wifiConnected = HotspotController.isWifiConnected(context)
                hasHotspotPerm = HotspotController.hasHotspotPermission(context)
            }) {
                Icon(Icons.Rounded.Refresh, contentDescription = "Refresh network status")
            }
        }

        errorBanner?.takeIf { it.isNotBlank() }?.let { err ->
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFFEE2E2)),
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(err, modifier = Modifier.padding(14.dp), fontSize = 13.sp, color = Color(0xFF991B1B))
            }
        }

        ModeOptionCard(
            selected = chosenMode == "hotspot",
            icon = Icons.Rounded.WifiTethering,
            accent = Color(0xFF059669),
            title = "Android Hotspot (Offline)",
            subtitle = "Starts a temporary LocalOnlyHotspot with auto-generated SSID & password. Works anywhere with zero router.",
            status = if (hasHotspotPerm) "Permission ready" else "Will ask Nearby Wi-Fi / Location permission",
            onClick = { if (!starting) onSelectMode("hotspot") }
        )

        ModeOptionCard(
            selected = chosenMode == "wifi",
            icon = Icons.Rounded.Wifi,
            accent = Color(0xFF2563EB),
            title = "Existing Wi-Fi Network",
            subtitle = "Share directly over the Wi-Fi network both Android and Windows are connected to. Avoid guest networks with AP isolation.",
            status = if (!wifiIp.isNullOrBlank()) "Detected local IP: $wifiIp" else "Not connected to local Wi-Fi yet",
            onClick = { if (!starting) onSelectMode("wifi") }
        )

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.65f)),
            shape = RoundedCornerShape(18.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Row(
                modifier = Modifier.padding(14.dp),
                verticalAlignment = Alignment.Top,
                horizontalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                Icon(Icons.Rounded.Shield, contentDescription = null, tint = Color(0xFF059669), modifier = Modifier.size(20.dp))
                Text(
                    when (shareKind) {
                        "storage" -> "Sharing your full internal storage (read-only) starts only after you approve below. Credentials auto-expire after 30 minutes and are revoked immediately when you tap Stop Sharing."
                        "folder" -> "Sharing your selected folder (read-only) starts only after you approve below. Credentials auto-expire after 30 minutes and are revoked immediately when you tap Stop Sharing."
                        else -> "Sharing starts only after you approve below. Credentials auto-expire after 30 minutes and are revoked immediately when you tap Stop Sharing."
                    },
                    fontSize = 12.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
            }
        }

        if (starting) {
            Card(
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                shape = RoundedCornerShape(20.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(
                    modifier = Modifier.padding(22.dp).fillMaxWidth(),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    CircularProgressIndicator()
                    Text(
                        if (chosenMode == "hotspot") "Starting Android Hotspot & detecting IP…" else "Starting WebDAV server…",
                        fontWeight = FontWeight.SemiBold,
                        fontSize = 14.sp,
                        textAlign = TextAlign.Center
                    )
                    OutlinedButton(onClick = onCancelStarting, shape = RoundedCornerShape(999.dp)) {
                        Icon(Icons.Rounded.Close, contentDescription = null)
                        Spacer(Modifier.width(6.dp))
                        Text("Cancel")
                    }
                }
            }
        } else {
            Button(
                onClick = requestAndStart,
                colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
                modifier = Modifier.fillMaxWidth().height(54.dp),
                shape = RoundedCornerShape(999.dp)
            ) {
                Icon(Icons.Rounded.Shield, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Start Sharing (Approve Access)", fontWeight = FontWeight.Bold)
            }
        }
    }
}

@Composable
private fun ModeOptionCard(
    selected: Boolean,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    accent: Color,
    title: String,
    subtitle: String,
    status: String,
    onClick: () -> Unit
) {
    val borderColor = if (selected) accent else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.12f)
    Card(
        colors = CardDefaults.cardColors(
            containerColor = if (selected) accent.copy(alpha = 0.09f) else MaterialTheme.colorScheme.surface
        ),
        shape = RoundedCornerShape(22.dp),
        modifier = Modifier
            .fillMaxWidth()
            .border(if (selected) 2.dp else 1.dp, borderColor, RoundedCornerShape(22.dp))
            .clickable(onClick = onClick)
    ) {
        Row(
            modifier = Modifier.padding(18.dp),
            verticalAlignment = Alignment.Top,
            horizontalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(48.dp)
                    .background(accent.copy(alpha = 0.16f), RoundedCornerShape(14.dp)),
                contentAlignment = Alignment.Center
            ) {
                Icon(icon, contentDescription = null, tint = accent, modifier = Modifier.size(26.dp))
            }
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(title, fontWeight = FontWeight.Bold, fontSize = 15.sp)
                Text(subtitle, fontSize = 12.sp, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(status, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, color = accent)
            }
            if (selected) {
                Icon(Icons.Rounded.CheckCircle, contentDescription = "Selected", tint = accent)
            }
        }
    }
}

@Composable
private fun WaitingForWindowsScreen(
    state: PcDirectState,
    onStop: () -> Unit,
    onChangeSource: () -> Unit
) {
    val context = LocalContext.current
    var showGuide by remember { mutableStateOf(true) }
    val httpUrl = "http://${state.bindIp}:${state.port}/"
    val uncPath = "\\\\${state.bindIp}@${state.port}\\DavWWWRoot\\"
    val ttlMin = (state.remainingTtlSecs / 60L).coerceAtLeast(0L)
    val ttlSec = (state.remainingTtlSecs % 60L).coerceAtLeast(0L)

    val headline = when (state.shareKind) {
        "storage" -> if (state.activeClientIp.isNotBlank()) "Storage Connected" else "Storage Ready for Windows…"
        "folder" -> if (state.activeClientIp.isNotBlank()) "Folder Connected" else "Folder Ready for Windows…"
        else -> "Waiting for Windows PC…"
    }
    val subline = when (state.shareKind) {
        "storage", "folder" -> {
            val lbl = state.rootLabel.ifBlank { if (state.shareKind == "storage") "Internal Storage" else "Shared Folder" }
            val served = if (state.bytesTransferred > 0L) " • ${formatSize(state.bytesTransferred)} sent" else ""
            String.format(Locale.US, "%s%s • Expires in %02d:%02d", lbl, served, ttlMin, ttlSec)
        }
        else -> String.format(
            Locale.US,
            "%d file(s) • %s • Session expires in %02d:%02d",
            state.totalFiles, formatSize(state.totalBytes), ttlMin, ttlSec
        )
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(24.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.fillMaxWidth().padding(20.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                RadarField(accent = Color(0xFF10B981), size = 148.dp, active = true) {
                    Box(
                        modifier = Modifier.size(62.dp).background(Color(0xFF10B981), CircleShape),
                        contentAlignment = Alignment.Center
                    ) {
                        val icon = when (state.shareKind) {
                            "storage" -> Icons.Rounded.Storage
                            "folder" -> Icons.Rounded.Folder
                            else -> Icons.Rounded.Computer
                        }
                        Icon(icon, contentDescription = null, tint = Color.White, modifier = Modifier.size(32.dp))
                    }
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PulsingStatusDot(color = Color(0xFF10B981), active = true, size = 11.dp)
                    Text(headline, fontSize = 18.sp, fontWeight = FontWeight.Bold)
                }
                Text(
                    subline,
                    fontSize = 12.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center
                )
                if (state.activeClientIp.isNotBlank() && state.shareKind != "files") {
                    Text(
                        "Connected PC: ${state.activeClientIp}",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.SemiBold,
                        color = Color(0xFF059669)
                    )
                }
            }
        }

        state.networkWarning?.takeIf { it.isNotBlank() }?.let { warn ->
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFFEF3C7)),
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(warn, modifier = Modifier.padding(14.dp), fontSize = 12.sp, color = Color(0xFF92400E))
            }
        }

        if (state.mode == "hotspot" && state.hotspotSsid.isNotBlank()) {
            Card(
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                shape = RoundedCornerShape(20.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text("1. Connect Windows to Hotspot", fontWeight = FontWeight.Bold, fontSize = 14.sp, color = Color(0xFF059669))
                    DirectCopyRow("HOTSPOT SSID", state.hotspotSsid) {
                        copyText(context, "Hotspot SSID", state.hotspotSsid)
                    }
                    HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f))
                    DirectCopyRow("HOTSPOT PASSWORD", state.hotspotPassword.ifBlank { "(open)" }) {
                        copyText(context, "Hotspot password", state.hotspotPassword)
                    }
                }
            }
        }

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(20.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    if (state.mode == "hotspot") "2. Open in Windows File Explorer or Browser" else "Open in Windows File Explorer or Browser",
                    fontWeight = FontWeight.Bold,
                    fontSize = 14.sp,
                    color = MaterialTheme.colorScheme.primary
                )
                DirectCopyRow("BROWSER / WEBDAV URL", httpUrl) {
                    copyText(context, "Address", httpUrl)
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f))
                DirectCopyRow("WINDOWS EXPLORER PATH", uncPath) {
                    copyText(context, "Explorer path", uncPath)
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f))
                DirectCopyRow("USERNAME", state.username) {
                    copyText(context, "Username", state.username)
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f))
                DirectCopyRow("SESSION PASSWORD", state.sessionPassword) {
                    copyText(context, "Password", state.sessionPassword)
                }

                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                    Button(
                        onClick = { copyText(context, "Address", httpUrl) },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Copy Address", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                    }
                    OutlinedButton(
                        onClick = { copyText(context, "Credentials", "Username: ${state.username}\nPassword: ${state.sessionPassword}") },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Text("Copy Login", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                    }
                }
            }
        }

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(18.dp),
            modifier = Modifier.fillMaxWidth().clickable { showGuide = !showGuide }
        ) {
            Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text("Windows 10 / 11 Instructions", fontWeight = FontWeight.Bold, fontSize = 13.sp)
                    Icon(if (showGuide) Icons.Rounded.ExpandLess else Icons.Rounded.ExpandMore, contentDescription = null)
                }
                AnimatedVisibility(visible = showGuide) {
                    Column(verticalArrangement = Arrangement.spacedBy(5.dp)) {
                        Text(
                            "• File Explorer: Press Win+R and paste the Explorer path above, OR right-click This PC → Add a network location → enter the URL and sign in with the username/password above (Digest Auth supported).",
                            fontSize = 12.sp,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                        Text(
                            "• Large files (50 MB – 100 GB): Windows File Explorer's built-in WebClient enforces a 50 MB default limit unless FileSizeLimitInBytes is raised in the Windows registry. For huge files with zero registry changes, open the URL above in Edge or Chrome (folder browsing & breadcrumbs included).",
                            fontSize = 12.sp,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                        Text(
                            "• If Windows cannot connect on shared Wi-Fi, the router may have guest/AP isolation enabled or Windows Firewall may block private discovery — switch to Android Hotspot mode.",
                            fontSize = 12.sp,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                }
            }
        }

        Row(horizontalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.fillMaxWidth()) {
            OutlinedButton(
                onClick = onChangeSource,
                modifier = Modifier.weight(1f).height(50.dp),
                shape = RoundedCornerShape(999.dp)
            ) {
                Text(if (state.shareKind == "files") "Change Files" else "Change Source")
            }
            Button(
                onClick = onStop,
                colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
                modifier = Modifier.weight(1f).height(50.dp),
                shape = RoundedCornerShape(999.dp)
            ) {
                Icon(Icons.Rounded.Stop, contentDescription = null)
                Spacer(Modifier.width(6.dp))
                Text("Stop Sharing", fontWeight = FontWeight.Bold)
            }
        }
    }
}

@Composable
private fun DirectCopyRow(label: String, value: String, onCopy: () -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(label, fontSize = 10.sp, fontWeight = FontWeight.Bold, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(
                value,
                fontSize = 14.sp,
                fontWeight = FontWeight.Bold,
                fontFamily = FontFamily.Monospace,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis
            )
        }
        IconButton(onClick = onCopy) {
            Icon(Icons.Rounded.ContentCopy, contentDescription = "Copy $label", tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

@Composable
private fun ActiveTransferScreen(
    state: PcDirectState,
    onCancel: () -> Unit
) {
    val isBatch = state.shareKind == "files" && state.totalBytes > 0L
    val progDone = if (isBatch) state.bytesTransferred else state.currentFileBytes
    val progTotal = if (isBatch) state.totalBytes else state.currentFileSize
    val progress = if (progTotal > 0L) {
        (progDone.toDouble() / progTotal.toDouble()).toFloat().coerceIn(0f, 1f)
    } else {
        0f
    }
    val pct = (progress * 100f).toInt()
    val mbps = state.speedBps / (1024.0 * 1024.0)

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Spacer(Modifier.height(6.dp))

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(26.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.fillMaxWidth().padding(24.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(14.dp)
            ) {
                Box(modifier = Modifier.size(168.dp), contentAlignment = Alignment.Center) {
                    Canvas(modifier = Modifier.fillMaxSize()) {
                        val stroke = 10.dp.toPx()
                        val r = (size.minDimension - stroke) / 2f
                        val center = Offset(size.width / 2f, size.height / 2f)
                        drawCircle(
                            color = Color(0xFF10B981).copy(alpha = 0.14f),
                            radius = r,
                            center = center,
                            style = Stroke(width = stroke)
                        )
                        drawArc(
                            color = Color(0xFF10B981),
                            startAngle = -90f,
                            sweepAngle = progress * 360f,
                            useCenter = false,
                            topLeft = Offset(center.x - r, center.y - r),
                            size = androidx.compose.ui.geometry.Size(r * 2f, r * 2f),
                            style = Stroke(width = stroke, cap = StrokeCap.Round)
                        )
                    }
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Text("$pct%", fontSize = 34.sp, fontWeight = FontWeight.Bold, color = Color(0xFF059669))
                        Text(
                            String.format(Locale.US, "%.1f MB/s", mbps),
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            color = MaterialTheme.colorScheme.onSurfaceVariant
                        )
                    }
                }

                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PulsingStatusDot(color = Color(0xFF10B981), active = true, size = 11.dp)
                    Text(
                        if (state.activeClientIp.isNotBlank()) "Sending to ${state.activeClientIp}" else "Sending to Windows PC",
                        fontWeight = FontWeight.Bold,
                        fontSize = 17.sp
                    )
                }

                if (state.activeFile.isNotBlank()) {
                    Text(
                        state.activeFile,
                        fontSize = 13.sp,
                        fontFamily = FontFamily.Monospace,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        textAlign = TextAlign.Center,
                        color = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                }

                LinearProgressIndicator(
                    progress = { progress },
                    modifier = Modifier.fillMaxWidth().height(8.dp).clip(RoundedCornerShape(999.dp)),
                    color = Color(0xFF10B981),
                    trackColor = Color(0xFF10B981).copy(alpha = 0.16f)
                )

                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    Text(
                        if (isBatch) "${formatSize(state.bytesTransferred)} / ${formatSize(state.totalBytes)}"
                        else "${formatSize(progDone)} / ${formatSize(progTotal)}",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold
                    )
                    Text(
                        if (isBatch) "${state.completedFiles}/${state.totalFiles} files • ${state.bufferSizeMb} MiB pool"
                        else "Total served: ${formatSize(state.bytesTransferred)} • ${state.bufferSizeMb} MiB",
                        fontSize = 12.sp,
                        color = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                }
            }
        }

        state.networkWarning?.takeIf { it.isNotBlank() }?.let { warn ->
            Card(
                colors = CardDefaults.cardColors(containerColor = Color(0xFFFEF3C7)),
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Text(warn, modifier = Modifier.padding(14.dp), fontSize = 12.sp, color = Color(0xFF92400E))
            }
        }

        Button(
            onClick = onCancel,
            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFE11D48)),
            modifier = Modifier.fillMaxWidth().height(52.dp),
            shape = RoundedCornerShape(999.dp)
        ) {
            Icon(Icons.Rounded.Close, contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text(if (state.shareKind == "files") "Cancel Transfer" else "Stop Sharing", fontWeight = FontWeight.Bold)
        }
    }
}

@Composable
private fun CompletedTransferScreen(
    state: PcDirectState,
    onSendMore: () -> Unit,
    onDone: () -> Unit
) {
    val reduce = rememberReduceMotion()
    val burst = remember { Animatable(if (reduce) 1f else 0f) }
    val checkScale = remember { Animatable(if (reduce) 1f else 0.35f) }

    LaunchedEffect(Unit) {
        if (!reduce) {
            checkScale.animateTo(1f, spring(dampingRatio = 0.55f, stiffness = 260f))
            burst.animateTo(1f, tween(900, easing = FastOutSlowInEasing))
        }
    }

    val avgMbps = state.avgSpeedBps / (1024.0 * 1024.0)
    val mins = state.elapsedSecs / 60L
    val secs = state.elapsedSecs % 60L
    val durationText = if (mins > 0L) String.format(Locale.US, "%dm %02ds", mins, secs) else "${secs}s"

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(20.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp)
    ) {
        Spacer(Modifier.height(10.dp))

        Card(
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
            shape = RoundedCornerShape(28.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Column(
                modifier = Modifier.fillMaxWidth().padding(28.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(14.dp)
            ) {
                Box(modifier = Modifier.size(164.dp), contentAlignment = Alignment.Center) {
                    Canvas(modifier = Modifier.fillMaxSize()) {
                        val center = Offset(size.width / 2f, size.height / 2f)
                        val maxR = size.minDimension * 0.48f
                        drawCircle(
                            brush = Brush.radialGradient(
                                colors = listOf(Color(0xFF10B981).copy(alpha = 0.28f), Color.Transparent),
                                center = center,
                                radius = maxR * 0.85f
                            ),
                            radius = maxR * 0.85f,
                            center = center
                        )
                        if (!reduce && burst.value < 1f) {
                            for (i in 0 until 12) {
                                val angle = (i * 30.0) * (PI / 180.0)
                                val dist = maxR * (0.45f + burst.value * 0.50f)
                                val p = Offset(
                                    center.x + (cos(angle) * dist).toFloat(),
                                    center.y + (sin(angle) * dist).toFloat()
                                )
                                drawCircle(
                                    color = (if (i % 2 == 0) Color(0xFF10B981) else Color(0xFF06B6D4))
                                        .copy(alpha = (1f - burst.value).coerceIn(0f, 1f)),
                                    radius = 5.dp.toPx() * (1f - burst.value * 0.5f),
                                    center = p
                                )
                            }
                        }
                    }
                    Box(
                        modifier = Modifier
                            .size((84f * checkScale.value).dp)
                            .background(Color(0xFF10B981), CircleShape),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(
                            Icons.Rounded.CheckCircle,
                            contentDescription = "Completed",
                            tint = Color.White,
                            modifier = Modifier.size((46f * checkScale.value).dp)
                        )
                    }
                }

                Text("Transfer Complete!", fontSize = 22.sp, fontWeight = FontWeight.Bold)
                Text(
                    "Windows finished downloading ${state.completedFiles} of ${state.totalFiles} file(s).",
                    fontSize = 13.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center
                )

                HorizontalDivider(color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.08f))

                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceEvenly) {
                    StatBlock("TOTAL SIZE", formatSize(state.bytesTransferred.coerceAtLeast(state.totalBytes)))
                    StatBlock("AVG SPEED", String.format(Locale.US, "%.1f MB/s", avgMbps))
                    StatBlock("DURATION", durationText)
                }

                Text(
                    "Tap Done or Send More Files to immediately revoke session credentials and turn off the temporary hotspot.",
                    fontSize = 11.sp,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center
                )
            }
        }

        Button(
            onClick = onSendMore,
            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
            modifier = Modifier.fillMaxWidth().height(52.dp),
            shape = RoundedCornerShape(999.dp)
        ) {
            Text("Send More Files", fontWeight = FontWeight.Bold)
        }
        OutlinedButton(
            onClick = onDone,
            modifier = Modifier.fillMaxWidth().height(50.dp),
            shape = RoundedCornerShape(999.dp)
        ) {
            Text("Done (Stop Sharing)")
        }
    }
}

@Composable
private fun StatBlock(label: String, value: String) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(label, fontSize = 10.sp, fontWeight = FontWeight.Bold, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Spacer(Modifier.height(2.dp))
        Text(value, fontSize = 15.sp, fontWeight = FontWeight.Bold)
    }
}

private fun extractTreeDisplayName(uri: Uri): String {
    return try {
        val docId = DocumentsContract.getTreeDocumentId(uri)
        val raw = docId.substringAfter(':', docId).trim('/')
        raw.substringAfterLast('/', raw).ifBlank { "Shared Folder" }
    } catch (_: Throwable) {
        "Shared Folder"
    }
}

private fun queryDirectSelectedFile(context: Context, uri: Uri, index: Int): DirectSelectedFile? {
    val resolver = context.contentResolver
    var name = "file_${index + 1}"
    var size = -1L
    var modifiedUnix = System.currentTimeMillis() / 1000L

    try {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val nameIdx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIdx >= 0 && !c.isNull(nameIdx)) {
                    c.getString(nameIdx)?.takeIf { it.isNotBlank() }?.let { name = it }
                }
                val sizeIdx = c.getColumnIndex(OpenableColumns.SIZE)
                if (sizeIdx >= 0 && !c.isNull(sizeIdx)) {
                    size = c.getLong(sizeIdx)
                }
            }
        }
    } catch (_: Throwable) {
    }

    if (size < 0L) {
        size = try {
            resolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: 0L
        } catch (_: Throwable) {
            0L
        }
    }
    if (size < 0L) size = 0L

    try {
        resolver.query(uri, arrayOf(DocumentsContract.Document.COLUMN_LAST_MODIFIED), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val modIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_LAST_MODIFIED)
                if (modIdx >= 0 && !c.isNull(modIdx)) {
                    val ms = c.getLong(modIdx)
                    if (ms > 0L) modifiedUnix = ms / 1000L
                }
            }
        }
    } catch (_: Throwable) {
    }

    val mime = try {
        resolver.getType(uri) ?: "application/octet-stream"
    } catch (_: Throwable) {
        "application/octet-stream"
    }

    val id = "${System.currentTimeMillis()}_${index}_${uri.hashCode().toUInt()}"
    return DirectSelectedFile(
        id = id,
        name = name,
        uri = uri.toString(),
        size = size,
        mimeType = mime,
        modifiedUnix = modifiedUnix
    )
}
