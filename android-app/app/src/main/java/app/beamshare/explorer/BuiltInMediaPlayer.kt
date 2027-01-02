package app.beamshare.explorer

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.view.LayoutInflater
import android.view.OrientationEventListener
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.annotation.OptIn
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.PlaybackParameters
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.ui.AspectRatioFrameLayout
import androidx.media3.ui.PlayerView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import java.util.Locale

private val PLAYBACK_SPEEDS = listOf(0.75f, 1.0f, 1.25f, 1.5f, 2.0f)

private fun Context.findActivity(): Activity? {
    var ctx = this
    while (ctx is ContextWrapper) {
        if (ctx is Activity) return ctx
        ctx = ctx.baseContext
    }
    return null
}

private fun formatMediaTime(ms: Long): String {
    if (ms <= 0L) return "0:00"
    val totalSec = ms / 1000L
    val h = totalSec / 3600L
    val m = (totalSec % 3600L) / 60L
    val s = totalSec % 60L
    return if (h > 0L) {
        String.format(Locale.US, "%d:%02d:%02d", h, m, s)
    } else {
        String.format(Locale.US, "%d:%02d", m, s)
    }
}

private fun formatSpeedLabel(speed: Float): String {
    return if (speed == 1.0f) "1×" else if (speed == 2.0f) "2×" else "${speed}×"
}

/**
 * Classifies a filename into built-in X-Share media playback vs external system app.
 * Documents (PDF, DOC, TXT, XLS, PPT, etc.) always return "external" so they open in
 * the device's default browser or document viewer.
 */
fun classifyMediaKind(fileName: String): String {
    val ext = fileName.substringAfterLast('.', "").lowercase(Locale.US)
    return when (ext) {
        "mp4", "mkv", "webm", "mov", "avi", "m4v", "3gp", "3g2", "ts", "m2ts", "mts",
        "flv", "f4v", "wmv", "asf", "mpg", "mpeg", "ogv", "vob", "divx" -> "video"

        "mp3", "wav", "ogg", "oga", "flac", "m4a", "aac", "opus", "wma", "amr",
        "aiff", "aif", "mid", "midi", "mka", "ac3", "weba" -> "audio"

        "jpg", "jpeg", "jpe", "png", "gif", "webp", "bmp", "heic", "heif", "avif",
        "ico", "tif", "tiff" -> "image"

        else -> "external"
    }
}

@OptIn(UnstableApi::class)
@Composable
fun BuiltInMediaPlayerDialog(
    entry: RemoteEntry,
    url: String,
    kind: String,
    onDismiss: () -> Unit
) {
    val context = LocalContext.current
    val activity = remember(context) { context.findActivity() }
    val config = LocalConfiguration.current
    val isLandscape = config.orientation == Configuration.ORIENTATION_LANDSCAPE

    var manualFullscreen by remember(url) { mutableStateOf(false) }
    var tempOrientationLock by remember(url) { mutableStateOf<String?>(null) } // "land" | "port" | null
    var wasLandscape by remember(url) { mutableStateOf(isLandscape) }
    LaunchedEffect(isLandscape) {
        if (wasLandscape && !isLandscape && kind == "video") {
            manualFullscreen = false
        }
        wasLandscape = isLandscape
    }
    val effectiveFullscreen = when (kind) {
        "video" -> manualFullscreen || isLandscape
        "image" -> manualFullscreen
        else -> false
    }

    // Enable auto-rotation for video while player is open; restore orientation & bars when closed.
    DisposableEffect(kind, activity) {
        val act = activity
        val prevOrientation = act?.requestedOrientation ?: ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        val prevCutoutMode = if (act != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            act.window?.attributes?.layoutInDisplayCutoutMode
                ?: WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT
        } else {
            0
        }
        if (act != null && kind == "video") {
            act.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
            act.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
        onDispose {
            if (act != null) {
                if (kind == "video") {
                    act.requestedOrientation = prevOrientation
                    act.window?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    act.window?.let { win ->
                        val lp = win.attributes
                        lp.layoutInDisplayCutoutMode = prevCutoutMode
                        win.attributes = lp
                    }
                }
                act.window?.let { win ->
                    val ctrl = WindowCompat.getInsetsController(win, win.decorView)
                    ctrl.show(WindowInsetsCompat.Type.systemBars())
                }
            }
        }
    }

    // Release manual orientation lock once the phone physically rotates to match it.
    DisposableEffect(kind, tempOrientationLock, activity) {
        val act = activity
        val lock = tempOrientationLock
        if (act != null && kind == "video" && lock != null) {
            val listener = object : OrientationEventListener(act) {
                override fun onOrientationChanged(deg: Int) {
                    if (deg == ORIENTATION_UNKNOWN) return
                    val nearPortrait = deg <= 25 || deg >= 335 || (deg in 155..205)
                    val nearLandscape = (deg in 65..115) || (deg in 245..295)
                    if ((lock == "port" && nearPortrait) || (lock == "land" && nearLandscape)) {
                        act.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
                        tempOrientationLock = null
                    }
                }
            }
            if (listener.canDetectOrientation()) {
                listener.enable()
            }
            onDispose {
                listener.disable()
            }
        } else {
            onDispose {}
        }
    }

    fun enterFullscreen() {
        manualFullscreen = true
        if (kind == "video" && activity != null) {
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            tempOrientationLock = "land"
        }
    }

    fun exitFullscreen() {
        manualFullscreen = false
        if (kind == "video" && activity != null) {
            if (isLandscape) {
                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                tempOrientationLock = "port"
            } else {
                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
                tempOrientationLock = null
            }
        }
    }

    fun toggleFullscreen() {
        if (effectiveFullscreen) exitFullscreen() else enterFullscreen()
    }

    fun handleCloseOrBack() {
        if (effectiveFullscreen) {
            exitFullscreen()
        } else {
            onDismiss()
        }
    }

    LaunchedEffect(effectiveFullscreen, activity) {
        val targetWin = activity?.window ?: return@LaunchedEffect
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val lp = targetWin.attributes
            lp.layoutInDisplayCutoutMode = if (effectiveFullscreen) {
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            } else {
                WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_DEFAULT
            }
            targetWin.attributes = lp
        }
        val ctrl = WindowCompat.getInsetsController(targetWin, targetWin.decorView)
        ctrl.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        if (effectiveFullscreen) {
            ctrl.hide(WindowInsetsCompat.Type.systemBars())
        } else {
            ctrl.show(WindowInsetsCompat.Type.systemBars())
        }
    }

    // Rendered as an in-Activity root overlay (NOT a separate Dialog window) so Android
    // orientation/screenSize changes resize the player synchronously across all OEMs.
    BackHandler(enabled = true) {
        handleCloseOrBack()
    }
    Box(modifier = Modifier.fillMaxSize()) {
        when (kind) {
            "image" -> BuiltInImageViewerContent(
                entry = entry,
                url = url,
                fullscreen = effectiveFullscreen,
                onToggleFullscreen = { manualFullscreen = !manualFullscreen },
                onClose = onDismiss,
                onOpenExternal = { PhoneStreamClient.openStreamUrl(context, url, entry.name) }
            )

            "audio" -> BuiltInAudioPlayerContent(
                entry = entry,
                url = url,
                onClose = onDismiss,
                onOpenExternal = { PhoneStreamClient.openStreamUrl(context, url, entry.name) }
            )

            else -> BuiltInVideoPlayerContent(
                entry = entry,
                url = url,
                fullscreen = effectiveFullscreen,
                orientation = config.orientation,
                onToggleFullscreen = { toggleFullscreen() },
                onToggleAutoRotate = {
                    activity?.let { act ->
                        act.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
                        tempOrientationLock = null
                    }
                },
                onClose = { handleCloseOrBack() },
                onCloseAll = onDismiss,
                onOpenExternal = { PhoneStreamClient.openStreamUrl(context, url, entry.name) }
            )
        }
    }
}

@OptIn(UnstableApi::class)
@Composable
private fun rememberStreamingExoPlayer(url: String): ExoPlayer {
    val context = LocalContext.current
    val player = remember(url) {
        val httpFactory = DefaultHttpDataSource.Factory()
            .setConnectTimeoutMs(8_000)
            .setReadTimeoutMs(15_000)
            .setAllowCrossProtocolRedirects(true)
        ExoPlayer.Builder(context)
            .setMediaSourceFactory(DefaultMediaSourceFactory(httpFactory))
            .build()
            .apply {
                setMediaItem(MediaItem.fromUri(Uri.parse(url)))
                prepare()
                playWhenReady = true
            }
    }
    DisposableEffect(player) {
        onDispose {
            try {
                player.release()
            } catch (_: Exception) {
            }
        }
    }
    return player
}

@OptIn(UnstableApi::class)
@Composable
private fun BuiltInVideoPlayerContent(
    entry: RemoteEntry,
    url: String,
    fullscreen: Boolean,
    orientation: Int,
    onToggleFullscreen: () -> Unit,
    onToggleAutoRotate: () -> Unit,
    onClose: () -> Unit,
    onCloseAll: () -> Unit,
    onOpenExternal: () -> Unit
) {
    val player = rememberStreamingExoPlayer(url)
    var isPlaying by remember(url) { mutableStateOf(true) }
    var isBuffering by remember(url) { mutableStateOf(true) }
    var streamError by remember(url) { mutableStateOf<String?>(null) }
    var positionMs by remember(url) { mutableLongStateOf(0L) }
    var durationMs by remember(url) { mutableLongStateOf(0L) }
    var bufferedMs by remember(url) { mutableLongStateOf(0L) }
    var isSeeking by remember(url) { mutableStateOf(false) }
    var seekPreviewMs by remember(url) { mutableLongStateOf(0L) }
    var muted by remember(url) { mutableStateOf(false) }
    var speedIdx by remember(url) { mutableIntStateOf(1) } // 1.0f
    var resizeMode by remember(url) { mutableIntStateOf(AspectRatioFrameLayout.RESIZE_MODE_FIT) }
    var controlsVisible by remember(url) { mutableStateOf(true) }
    var lastInteraction by remember(url) { mutableLongStateOf(System.currentTimeMillis()) }

    DisposableEffect(player) {
        val listener = object : Player.Listener {
            override fun onPlaybackStateChanged(playbackState: Int) {
                isBuffering = playbackState == Player.STATE_BUFFERING
                if (player.duration > 0L) durationMs = player.duration
                if (playbackState == Player.STATE_ENDED) {
                    isPlaying = false
                    controlsVisible = true
                }
            }

            override fun onIsPlayingChanged(playing: Boolean) {
                isPlaying = playing
                if (playing) {
                    lastInteraction = System.currentTimeMillis()
                }
            }

            override fun onPlayerError(error: PlaybackException) {
                isBuffering = false
                controlsVisible = true
                streamError = "Could not play this format in the built-in player (${error.errorCodeName})."
            }
        }
        player.addListener(listener)
        onDispose {
            player.removeListener(listener)
        }
    }

    LaunchedEffect(player) {
        while (true) {
            if (!isSeeking) {
                positionMs = player.currentPosition.coerceAtLeast(0L)
            }
            if (player.duration > 0L) {
                durationMs = player.duration
            }
            bufferedMs = player.bufferedPosition.coerceAtLeast(0L)
            delay(250L)
        }
    }

    LaunchedEffect(controlsVisible, isPlaying, isSeeking, lastInteraction) {
        if (controlsVisible && isPlaying && !isSeeking && streamError == null) {
            delay(3500L)
            controlsVisible = false
        }
    }

    fun pokeControls() {
        controlsVisible = true
        lastInteraction = System.currentTimeMillis()
    }

    fun togglePlayPause() {
        if (player.playbackState == Player.STATE_ENDED) {
            player.seekTo(0L)
            player.playWhenReady = true
        } else {
            player.playWhenReady = !player.playWhenReady
        }
        pokeControls()
    }

    fun seekBy(deltaMs: Long) {
        val target = (player.currentPosition + deltaMs).coerceIn(
            0L,
            if (durationMs > 0L) durationMs else Long.MAX_VALUE
        )
        player.seekTo(target)
        positionMs = target
        pokeControls()
    }

    val resizeLabel = when (resizeMode) {
        AspectRatioFrameLayout.RESIZE_MODE_ZOOM -> "Fill"
        AspectRatioFrameLayout.RESIZE_MODE_FILL -> "Stretch"
        else -> "16:9 Fit"
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(if (fullscreen) Color.Black else Color(0xE6060B16))
            .then(if (fullscreen) Modifier else Modifier.windowInsetsPadding(WindowInsets.safeDrawing))
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null
            ) {
                if (!fullscreen) onCloseAll()
            },
        contentAlignment = Alignment.Center
    ) {
        Column(
            modifier = if (fullscreen) {
                Modifier.fillMaxSize()
            } else {
                Modifier
                    .fillMaxWidth(0.96f)
                    .wrapContentHeight()
                    .clip(RoundedCornerShape(18.dp))
                    .background(Color(0xFF0B1120))
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null
                    ) {}
            },
            verticalArrangement = Arrangement.Center
        ) {
            // Top bar in windowed mode
            if (!fullscreen) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            entry.name,
                            color = Color.White,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Bold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                        Text(
                            "X-Share Player • 16:9 • Live zero-copy",
                            color = Color(0xFF94A3B8),
                            fontSize = 11.sp
                        )
                    }
                    IconButton(onClick = onToggleAutoRotate) {
                        Icon(
                            Icons.Rounded.ScreenRotation,
                            contentDescription = "Auto-rotate",
                            tint = Color(0xFFCBD5E1)
                        )
                    }
                    IconButton(onClick = onCloseAll) {
                        Icon(Icons.Rounded.Close, contentDescription = "Close", tint = Color.White)
                    }
                }
            }

            // Video surface container: 16:9 default when windowed, full edge-to-edge in fullscreen
            Box(
                modifier = (if (fullscreen) {
                    Modifier.fillMaxSize()
                } else {
                    Modifier
                        .fillMaxWidth()
                        .aspectRatio(16f / 9f)
                })
                    .clip(androidx.compose.ui.graphics.RectangleShape)
                    .background(Color.Black)
                    .pointerInput(url) {
                        detectTapGestures(
                            onTap = {
                                if (controlsVisible) {
                                    controlsVisible = false
                                } else {
                                    pokeControls()
                                }
                            },
                            onDoubleTap = { offset ->
                                if (offset.x < size.width / 2f) {
                                    seekBy(-10_000L)
                                } else {
                                    seekBy(10_000L)
                                }
                            }
                        )
                    },
                contentAlignment = Alignment.Center
            ) {
                // Use TextureView-backed PlayerView (via XML) so rotation never punches outside
                // Compose bounds or freezes at stale SurfaceView coordinates.
                AndroidView(
                    factory = { ctx ->
                        (LayoutInflater.from(ctx).inflate(R.layout.xshare_player_view, null, false) as PlayerView).apply {
                            useController = false
                            setShutterBackgroundColor(android.graphics.Color.BLACK)
                            keepScreenOn = true
                            this.resizeMode = resizeMode
                            this.player = player
                            tag = Pair(orientation, fullscreen)
                        }
                    },
                    update = { view ->
                        if (view.player !== player) view.player = player
                        if (view.resizeMode != resizeMode) view.resizeMode = resizeMode
                        val curState = Pair(orientation, fullscreen)
                        if (view.tag != curState) {
                            view.tag = curState
                            view.post {
                                view.requestLayout()
                                view.videoSurfaceView?.requestLayout()
                            }
                        }
                    },
                    modifier = Modifier.fillMaxSize()
                )

                if (isBuffering && streamError == null) {
                    CircularProgressIndicator(
                        color = Color(0xFFEF4444),
                        strokeWidth = 3.dp,
                        modifier = Modifier.size(44.dp)
                    )
                }

                streamError?.let { err ->
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .background(Color(0xD90B1120))
                            .padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center
                    ) {
                        Icon(
                            Icons.Rounded.ErrorOutline,
                            contentDescription = null,
                            tint = Color(0xFFF87171),
                            modifier = Modifier.size(38.dp)
                        )
                        Spacer(Modifier.height(8.dp))
                        Text(
                            err,
                            color = Color(0xFFE2E8F0),
                            fontSize = 13.sp,
                            maxLines = 3,
                            overflow = TextOverflow.Ellipsis
                        )
                        Spacer(Modifier.height(12.dp))
                        Button(
                            onClick = onOpenExternal,
                            colors = ButtonDefaults.buttonColors(
                                containerColor = Color(0xFF2563EB),
                                contentColor = Color.White
                            ),
                            shape = RoundedCornerShape(999.dp)
                        ) {
                            Icon(Icons.Rounded.OpenInNew, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Open Externally", fontSize = 12.sp)
                        }
                    }
                }

                // Overlay controls
                androidx.compose.animation.AnimatedVisibility(
                    visible = controlsVisible && streamError == null,
                    enter = fadeIn(tween(180)),
                    exit = fadeOut(tween(220)),
                    modifier = Modifier.fillMaxSize()
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .background(
                                Brush.verticalGradient(
                                    colors = listOf(
                                        Color(0xB3000000),
                                        Color(0x22000000),
                                        Color(0xCC000000)
                                    )
                                )
                            )
                            .then(if (fullscreen) Modifier.windowInsetsPadding(WindowInsets.displayCutout) else Modifier)
                    ) {
                        // Top bar inside fullscreen overlay
                        if (fullscreen) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .align(Alignment.TopCenter)
                                    .padding(horizontal = 16.dp, vertical = 12.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                Text(
                                    entry.name,
                                    color = Color.White,
                                    fontSize = 14.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f)
                                )
                                IconButton(onClick = onToggleAutoRotate) {
                                    Icon(
                                        Icons.Rounded.ScreenRotation,
                                        contentDescription = "Auto-rotate",
                                        tint = Color.White
                                    )
                                }
                                IconButton(onClick = onClose) {
                                    Icon(
                                        Icons.Rounded.Close,
                                        contentDescription = "Exit fullscreen",
                                        tint = Color.White
                                    )
                                }
                            }
                        }

                        // Center transport buttons (-10s, Play/Pause, +10s)
                        Row(
                            modifier = Modifier.align(Alignment.Center),
                            horizontalArrangement = Arrangement.spacedBy(24.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            IconButton(
                                onClick = { seekBy(-10_000L) },
                                modifier = Modifier
                                    .size(46.dp)
                                    .background(Color(0x66000000), CircleShape)
                            ) {
                                Icon(
                                    Icons.Rounded.Replay10,
                                    contentDescription = "Back 10 seconds",
                                    tint = Color.White,
                                    modifier = Modifier.size(28.dp)
                                )
                            }
                            IconButton(
                                onClick = { togglePlayPause() },
                                modifier = Modifier
                                    .size(62.dp)
                                    .background(Color(0xCCDC2626), CircleShape)
                            ) {
                                Icon(
                                    if (isPlaying) Icons.Rounded.Pause else Icons.Rounded.PlayArrow,
                                    contentDescription = if (isPlaying) "Pause" else "Play",
                                    tint = Color.White,
                                    modifier = Modifier.size(36.dp)
                                )
                            }
                            IconButton(
                                onClick = { seekBy(10_000L) },
                                modifier = Modifier
                                    .size(46.dp)
                                    .background(Color(0x66000000), CircleShape)
                            ) {
                                Icon(
                                    Icons.Rounded.Forward10,
                                    contentDescription = "Forward 10 seconds",
                                    tint = Color.White,
                                    modifier = Modifier.size(28.dp)
                                )
                            }
                        }

                        // Bottom seek bar & toolbar
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .align(Alignment.BottomCenter)
                                .padding(horizontal = 12.dp, vertical = if (fullscreen) 10.dp else 6.dp)
                        ) {
                            val activePos = if (isSeeking) seekPreviewMs else positionMs
                            val maxDur = durationMs.coerceAtLeast(1L)
                            val sliderVal = if (durationMs > 0L) {
                                (activePos.toFloat() / maxDur.toFloat()).coerceIn(0f, 1f)
                            } else {
                                0f
                            }
                            Slider(
                                value = sliderVal,
                                onValueChange = { frac ->
                                    isSeeking = true
                                    seekPreviewMs = (frac * maxDur).toLong()
                                    lastInteraction = System.currentTimeMillis()
                                },
                                onValueChangeFinished = {
                                    if (durationMs > 0L) {
                                        player.seekTo(seekPreviewMs)
                                        positionMs = seekPreviewMs
                                    }
                                    isSeeking = false
                                    lastInteraction = System.currentTimeMillis()
                                },
                                enabled = durationMs > 0L,
                                colors = SliderDefaults.colors(
                                    thumbColor = Color(0xFFEF4444),
                                    activeTrackColor = Color(0xFFEF4444),
                                    inactiveTrackColor = Color(0x66FFFFFF)
                                ),
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .height(26.dp)
                            )
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    Text(
                                        "${formatMediaTime(activePos)} / ${formatMediaTime(durationMs)}",
                                        color = Color.White,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace
                                    )
                                    if (bufferedMs > activePos + 2000L && durationMs > 0L) {
                                        Spacer(Modifier.width(6.dp))
                                        Text(
                                            "• buf ${formatMediaTime(bufferedMs)}",
                                            color = Color(0xFF94A3B8),
                                            fontSize = 10.sp,
                                            fontFamily = FontFamily.Monospace
                                        )
                                    }
                                }
                                Row(verticalAlignment = Alignment.CenterVertically) {
                                    IconButton(
                                        onClick = {
                                            muted = !muted
                                            player.volume = if (muted) 0f else 1f
                                            pokeControls()
                                        },
                                        modifier = Modifier.size(34.dp)
                                    ) {
                                        Icon(
                                            if (muted) Icons.Rounded.VolumeOff else Icons.Rounded.VolumeUp,
                                            contentDescription = "Mute",
                                            tint = Color.White,
                                            modifier = Modifier.size(20.dp)
                                        )
                                    }
                                    TextButton(
                                        onClick = {
                                            speedIdx = (speedIdx + 1) % PLAYBACK_SPEEDS.size
                                            player.playbackParameters =
                                                PlaybackParameters(PLAYBACK_SPEEDS[speedIdx])
                                            pokeControls()
                                        },
                                        contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                                        modifier = Modifier.height(30.dp)
                                    ) {
                                        Text(
                                            formatSpeedLabel(PLAYBACK_SPEEDS[speedIdx]),
                                            color = Color.White,
                                            fontSize = 11.sp,
                                            fontWeight = FontWeight.Bold
                                        )
                                    }
                                    TextButton(
                                        onClick = {
                                            resizeMode = when (resizeMode) {
                                                AspectRatioFrameLayout.RESIZE_MODE_FIT ->
                                                    AspectRatioFrameLayout.RESIZE_MODE_ZOOM
                                                AspectRatioFrameLayout.RESIZE_MODE_ZOOM ->
                                                    AspectRatioFrameLayout.RESIZE_MODE_FILL
                                                else -> AspectRatioFrameLayout.RESIZE_MODE_FIT
                                            }
                                            pokeControls()
                                        },
                                        contentPadding = PaddingValues(horizontal = 6.dp, vertical = 2.dp),
                                        modifier = Modifier.height(30.dp)
                                    ) {
                                        Text(
                                            resizeLabel,
                                            color = Color(0xFFCBD5E1),
                                            fontSize = 11.sp
                                        )
                                    }
                                    IconButton(
                                        onClick = {
                                            onToggleFullscreen()
                                            pokeControls()
                                        },
                                        modifier = Modifier.size(34.dp)
                                    ) {
                                        Icon(
                                            if (fullscreen) Icons.Rounded.FullscreenExit else Icons.Rounded.Fullscreen,
                                            contentDescription = if (fullscreen) "Exit fullscreen" else "Fullscreen",
                                            tint = Color.White,
                                            modifier = Modifier.size(22.dp)
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Compact footer bar in windowed mode
            if (!fullscreen) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(
                        "Double-tap sides ±10s • Rotate phone for auto fullscreen",
                        color = Color(0xFF94A3B8),
                        fontSize = 11.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f)
                    )
                    TextButton(
                        onClick = onToggleFullscreen,
                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 4.dp)
                    ) {
                        Icon(
                            Icons.Rounded.Fullscreen,
                            contentDescription = null,
                            tint = Color(0xFFF87171),
                            modifier = Modifier.size(16.dp)
                        )
                        Spacer(Modifier.width(4.dp))
                        Text("Fullscreen", color = Color(0xFFF87171), fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        }
    }
}

@OptIn(UnstableApi::class)
@Composable
private fun BuiltInAudioPlayerContent(
    entry: RemoteEntry,
    url: String,
    onClose: () -> Unit,
    onOpenExternal: () -> Unit
) {
    val player = rememberStreamingExoPlayer(url)
    var isPlaying by remember(url) { mutableStateOf(true) }
    var isBuffering by remember(url) { mutableStateOf(true) }
    var streamError by remember(url) { mutableStateOf<String?>(null) }
    var positionMs by remember(url) { mutableLongStateOf(0L) }
    var durationMs by remember(url) { mutableLongStateOf(0L) }
    var isSeeking by remember(url) { mutableStateOf(false) }
    var seekPreviewMs by remember(url) { mutableLongStateOf(0L) }
    var muted by remember(url) { mutableStateOf(false) }
    var loop by remember(url) { mutableStateOf(false) }
    var speedIdx by remember(url) { mutableIntStateOf(1) }

    DisposableEffect(player) {
        val listener = object : Player.Listener {
            override fun onPlaybackStateChanged(playbackState: Int) {
                isBuffering = playbackState == Player.STATE_BUFFERING
                if (player.duration > 0L) durationMs = player.duration
                if (playbackState == Player.STATE_ENDED && !loop) {
                    isPlaying = false
                }
            }

            override fun onIsPlayingChanged(playing: Boolean) {
                isPlaying = playing
            }

            override fun onPlayerError(error: PlaybackException) {
                isBuffering = false
                streamError = "Could not play this audio format in the built-in player (${error.errorCodeName})."
            }
        }
        player.addListener(listener)
        onDispose {
            player.removeListener(listener)
        }
    }

    LaunchedEffect(player) {
        while (true) {
            if (!isSeeking) {
                positionMs = player.currentPosition.coerceAtLeast(0L)
            }
            if (player.duration > 0L) {
                durationMs = player.duration
            }
            delay(250L)
        }
    }

    val pulse = rememberInfiniteTransition(label = "eq")
    val barHeights = listOf(0, 1, 2, 3, 4).map { idx ->
        pulse.animateFloat(
            initialValue = 0.25f,
            targetValue = 1.0f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = 420 + idx * 110, easing = FastOutSlowInEasing),
                repeatMode = RepeatMode.Reverse
            ),
            label = "bar$idx"
        ).value
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xD9060B16))
            .windowInsetsPadding(WindowInsets.safeDrawing)
            .clickable(
                interactionSource = remember { MutableInteractionSource() },
                indication = null
            ) { onClose() },
        contentAlignment = Alignment.Center
    ) {
        Surface(
            shape = RoundedCornerShape(24.dp),
            color = Color(0xFF0F172A),
            modifier = Modifier
                .fillMaxWidth(0.92f)
                .clickable(
                    interactionSource = remember { MutableInteractionSource() },
                    indication = null
                ) {}
        ) {
            Column(
                modifier = Modifier.padding(18.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            entry.name,
                            color = Color.White,
                            fontWeight = FontWeight.Bold,
                            fontSize = 15.sp,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis
                        )
                        Text(
                            "X-Share Music • ${formatSize(entry.size)} • Zero-copy stream",
                            color = Color(0xFFF472B6),
                            fontSize = 11.sp
                        )
                    }
                    IconButton(onClick = onClose) {
                        Icon(Icons.Rounded.Close, contentDescription = "Close", tint = Color.White)
                    }
                }

                // Equalizer emblem
                Box(
                    modifier = Modifier
                        .size(116.dp)
                        .clip(RoundedCornerShape(24.dp))
                        .background(
                            Brush.linearGradient(
                                listOf(Color(0xFF4C1D95), Color(0xFFDB2777))
                            )
                        ),
                    contentAlignment = Alignment.Center
                ) {
                    if (isBuffering && streamError == null) {
                        CircularProgressIndicator(color = Color.White, strokeWidth = 3.dp)
                    } else if (isPlaying && streamError == null) {
                        Row(
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                            verticalAlignment = Alignment.Bottom,
                            modifier = Modifier.height(48.dp)
                        ) {
                            barHeights.forEach { frac ->
                                Box(
                                    modifier = Modifier
                                        .width(8.dp)
                                        .height((10.dp + 38.dp * frac))
                                        .clip(RoundedCornerShape(4.dp))
                                        .background(Color.White)
                                )
                            }
                        }
                    } else {
                        Icon(
                            Icons.Rounded.MusicNote,
                            contentDescription = null,
                            tint = Color.White,
                            modifier = Modifier.size(52.dp)
                        )
                    }
                }

                streamError?.let { err ->
                    Text(err, color = Color(0xFFFCA5A5), fontSize = 12.sp)
                    Button(
                        onClick = onOpenExternal,
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF2563EB)),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.OpenInNew, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Open Externally")
                    }
                }

                val activePos = if (isSeeking) seekPreviewMs else positionMs
                val maxDur = durationMs.coerceAtLeast(1L)
                Slider(
                    value = if (durationMs > 0L) (activePos.toFloat() / maxDur.toFloat()).coerceIn(0f, 1f) else 0f,
                    onValueChange = { frac ->
                        isSeeking = true
                        seekPreviewMs = (frac * maxDur).toLong()
                    },
                    onValueChangeFinished = {
                        if (durationMs > 0L) {
                            player.seekTo(seekPreviewMs)
                            positionMs = seekPreviewMs
                        }
                        isSeeking = false
                    },
                    enabled = durationMs > 0L,
                    colors = SliderDefaults.colors(
                        thumbColor = Color(0xFFF472B6),
                        activeTrackColor = Color(0xFFEC4899),
                        inactiveTrackColor = Color(0x44FFFFFF)
                    ),
                    modifier = Modifier.fillMaxWidth()
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(formatMediaTime(activePos), color = Color(0xFFCBD5E1), fontSize = 11.sp, fontFamily = FontFamily.Monospace)
                    Text(formatMediaTime(durationMs), color = Color(0xFF94A3B8), fontSize = 11.sp, fontFamily = FontFamily.Monospace)
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceEvenly,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    IconButton(onClick = {
                        loop = !loop
                        player.repeatMode = if (loop) Player.REPEAT_MODE_ONE else Player.REPEAT_MODE_OFF
                    }) {
                        Icon(
                            Icons.Rounded.Repeat,
                            contentDescription = "Loop",
                            tint = if (loop) Color(0xFFF472B6) else Color(0xFF94A3B8)
                        )
                    }
                    IconButton(onClick = {
                        val t = (player.currentPosition - 10_000L).coerceAtLeast(0L)
                        player.seekTo(t)
                        positionMs = t
                    }) {
                        Icon(Icons.Rounded.Replay10, contentDescription = "Back 10s", tint = Color.White, modifier = Modifier.size(28.dp))
                    }
                    IconButton(
                        onClick = {
                            if (player.playbackState == Player.STATE_ENDED) {
                                player.seekTo(0L)
                                player.playWhenReady = true
                            } else {
                                player.playWhenReady = !player.playWhenReady
                            }
                        },
                        modifier = Modifier
                            .size(58.dp)
                            .background(Color(0xFFDB2777), CircleShape)
                    ) {
                        Icon(
                            if (isPlaying) Icons.Rounded.Pause else Icons.Rounded.PlayArrow,
                            contentDescription = "Play or pause",
                            tint = Color.White,
                            modifier = Modifier.size(34.dp)
                        )
                    }
                    IconButton(onClick = {
                        val maxPos = if (durationMs > 0L) durationMs else Long.MAX_VALUE
                        val t = (player.currentPosition + 10_000L).coerceAtMost(maxPos)
                        player.seekTo(t)
                        positionMs = t
                    }) {
                        Icon(Icons.Rounded.Forward10, contentDescription = "Forward 10s", tint = Color.White, modifier = Modifier.size(28.dp))
                    }
                    IconButton(onClick = {
                        muted = !muted
                        player.volume = if (muted) 0f else 1f
                    }) {
                        Icon(
                            if (muted) Icons.Rounded.VolumeOff else Icons.Rounded.VolumeUp,
                            contentDescription = "Mute",
                            tint = if (muted) Color(0xFFF87171) else Color(0xFF94A3B8)
                        )
                    }
                }

                TextButton(
                    onClick = {
                        speedIdx = (speedIdx + 1) % PLAYBACK_SPEEDS.size
                        player.playbackParameters = PlaybackParameters(PLAYBACK_SPEEDS[speedIdx])
                    }
                ) {
                    Text(
                        "Speed: ${formatSpeedLabel(PLAYBACK_SPEEDS[speedIdx])}",
                        color = Color(0xFFCBD5E1),
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold
                    )
                }
            }
        }
    }
}

@Composable
private fun BuiltInImageViewerContent(
    entry: RemoteEntry,
    url: String,
    fullscreen: Boolean,
    onToggleFullscreen: () -> Unit,
    onClose: () -> Unit,
    onOpenExternal: () -> Unit
) {
    var loading by remember(url) { mutableStateOf(true) }
    var bmp by remember(url) { mutableStateOf<Bitmap?>(null) }
    var errorMsg by remember(url) { mutableStateOf<String?>(null) }
    var scale by remember(url) { mutableFloatStateOf(1f) }
    var offset by remember(url) { mutableStateOf(Offset.Zero) }

    LaunchedEffect(url) {
        loading = true
        errorMsg = null
        val loaded = withContext(Dispatchers.IO) {
            PhoneStreamClient.loadImageThumbnail(url, maxDimPx = 2560, maxBytes = 40L * 1024L * 1024L)
        }
        if (loaded != null) {
            bmp = loaded
        } else {
            errorMsg = "Could not decode this image inline."
        }
        loading = false
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color(0xF5060B16))
            .windowInsetsPadding(WindowInsets.safeDrawing)
    ) {
        Box(
            modifier = Modifier
                .fillMaxSize()
                .pointerInput(url) {
                    detectTapGestures(
                        onDoubleTap = {
                            if (scale > 1.2f) {
                                scale = 1f
                                offset = Offset.Zero
                            } else {
                                scale = 2.5f
                            }
                        },
                        onTap = { onToggleFullscreen() }
                    )
                }
                .pointerInput(url) {
                    detectTransformGestures { _, pan, zoom, _ ->
                        val nextScale = (scale * zoom).coerceIn(1f, 5f)
                        scale = nextScale
                        offset = if (nextScale > 1.01f) {
                            Offset(offset.x + pan.x, offset.y + pan.y)
                        } else {
                            Offset.Zero
                        }
                    }
                },
            contentAlignment = Alignment.Center
        ) {
            val loadedBmp = bmp
            if (loadedBmp != null) {
                Image(
                    bitmap = loadedBmp.asImageBitmap(),
                    contentDescription = entry.name,
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .fillMaxSize()
                        .graphicsLayer {
                            scaleX = scale
                            scaleY = scale
                            translationX = offset.x
                            translationY = offset.y
                        }
                )
            } else if (loading) {
                CircularProgressIndicator(color = Color.White)
            } else {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    modifier = Modifier.padding(24.dp)
                ) {
                    Text(errorMsg ?: "Failed to open image.", color = Color(0xFFE2E8F0), fontSize = 14.sp)
                    Button(
                        onClick = onOpenExternal,
                        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF2563EB)),
                        shape = RoundedCornerShape(999.dp)
                    ) {
                        Icon(Icons.Rounded.OpenInNew, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Open Externally")
                    }
                }
            }
        }

        AnimatedVisibility(
            visible = !fullscreen,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier.align(Alignment.TopCenter)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(Color(0xB30B1120))
                    .statusBarsPadding()
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically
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
                        "${formatSize(entry.size)} • Pinch or double-tap to zoom",
                        color = Color(0xFF94A3B8),
                        fontSize = 11.sp
                    )
                }
                IconButton(onClick = {
                    scale = 1f
                    offset = Offset.Zero
                }) {
                    Icon(Icons.Rounded.FitScreen, contentDescription = "Reset zoom", tint = Color.White)
                }
                IconButton(onClick = onToggleFullscreen) {
                    Icon(Icons.Rounded.Fullscreen, contentDescription = "Fullscreen", tint = Color.White)
                }
                IconButton(onClick = onClose) {
                    Icon(Icons.Rounded.Close, contentDescription = "Close", tint = Color.White)
                }
            }
        }

        AnimatedVisibility(
            visible = !fullscreen && bmp != null,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = 24.dp)
        ) {
            Surface(
                shape = RoundedCornerShape(999.dp),
                color = Color(0xCC0F172A)
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp)
                ) {
                    IconButton(onClick = {
                        scale = (scale - 0.5f).coerceAtLeast(1f)
                        if (scale <= 1.01f) offset = Offset.Zero
                    }) {
                        Icon(Icons.Rounded.ZoomOut, contentDescription = "Zoom out", tint = Color.White)
                    }
                    Text(
                        "${(scale * 100).toInt()}%",
                        color = Color.White,
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace
                    )
                    IconButton(onClick = {
                        scale = (scale + 0.5f).coerceAtMost(5f)
                    }) {
                        Icon(Icons.Rounded.ZoomIn, contentDescription = "Zoom in", tint = Color.White)
                    }
                }
            }
        }
    }
}
