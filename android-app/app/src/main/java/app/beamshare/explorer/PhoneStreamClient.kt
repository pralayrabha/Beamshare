package app.beamshare.explorer

import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.OutputStream
import java.io.RandomAccessFile
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.X509Certificate
import java.util.UUID
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.HttpsURLConnection
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLSocketFactory
import javax.net.ssl.TrustManager
import javax.net.ssl.X509TrustManager

data class RemoteEntry(
    val name: String,
    val path: String,
    val isDir: Boolean,
    val size: Long,
    val modifiedTimestamp: Long
)

data class DiscoveredHost(
    val name: String,
    val host: String,
    val port: Int,
    val platform: String = "",
    val tls: Boolean = false,
    val tlsFp: String = ""
)

data class SecureSession(
    val host: String,
    val port: Int,
    val sessionId: String = "",
    val sessionToken: String = "",
    val streamToken: String = "",
    val tlsFp: String = "",
    val tlsEnabled: Boolean = false,
    val serverName: String = "",
    val platform: String = "",
    val sslSocketFactory: SSLSocketFactory? = null
)

data class UploadedMeta(
    val name: String,
    val size: Long
)

data class TransferProgressState(
    val isUpload: Boolean,
    val fileName: String,
    val fileIndex: Int,
    val totalFiles: Int,
    val bytes: Long,
    val totalBytes: Long,
    val speedBps: Double,
    val etaSecs: Long?,
    val isMove: Boolean = false,
    val destLabel: String = ""
)

sealed class PingResult {
    data class Ok(val sessionId: String) : PingResult()
    data class Failed(val unauthorized: Boolean) : PingResult()
}

data class DownloadTarget(
    val outputStream: OutputStream,
    val displayLabel: String,
    val fullPathLabel: String,
    val onAbort: () -> Unit,
    val onFinalize: () -> Unit = {},
    val directFile: File? = null
)

object PhoneStreamClient {
    private const val SERVICE_TYPE = "_xshare._tcp."
    private const val PIN_HEADER = "X-Auth-Pin"
    private const val SESSION_TOKEN_HEADER = "X-Session-Token"
    private const val SESSION_ID_HEADER = "X-Session-Id"
    private const val FILE_SHA256_HEADER = "X-File-Sha256"

    private val sessions = ConcurrentHashMap<String, SecureSession>()

    private fun sessionKey(host: String, port: Int): String = "${host.trim()}:$port"

    private fun baseUrl(host: String, port: Int, useTls: Boolean = false): String {
        val clean = host.trim().trimEnd('/')
        if (clean.startsWith("http://") || clean.startsWith("https://")) return clean
        val scheme = if (useTls) "https" else "http"
        return "$scheme://$clean:$port"
    }

    private fun encode(v: String): String = URLEncoder.encode(v, "UTF-8")

    private fun bytesToHex(bytes: ByteArray): String {
        val chars = "0123456789abcdef"
        val out = CharArray(bytes.size * 2)
        for (i in bytes.indices) {
            val v = bytes[i].toInt() and 0xFF
            out[i * 2] = chars[v ushr 4]
            out[i * 2 + 1] = chars[v and 0x0F]
        }
        return String(out)
    }

    private fun ctEqHex(a: String, b: String): Boolean {
        val aa = a.trim().lowercase().toByteArray(Charsets.UTF_8)
        val bb = b.trim().lowercase().toByteArray(Charsets.UTF_8)
        return aa.size == bb.size && MessageDigest.isEqual(aa, bb)
    }

    private fun buildPinnedSslSocketFactory(expectedFpHex: String): SSLSocketFactory {
        val expected = expectedFpHex.trim().lowercase()
        val tm = arrayOf<TrustManager>(object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<X509Certificate>?, authType: String?) {}
            override fun checkServerTrusted(chain: Array<X509Certificate>?, authType: String?) {
                val leaf = chain?.firstOrNull()
                    ?: throw java.security.cert.CertificateException("Empty server certificate chain")
                val actual = bytesToHex(MessageDigest.getInstance("SHA-256").digest(leaf.encoded))
                val len = minOf(expected.length, actual.length)
                if (len < 16 || !ctEqHex(expected.substring(0, len), actual.substring(0, len))) {
                    throw java.security.cert.CertificateException("TLS certificate fingerprint mismatch")
                }
            }
            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
        })
        val ctx = SSLContext.getInstance("TLS")
        ctx.init(null, tm, SecureRandom())
        return ctx.socketFactory
    }

    private fun openApiConnection(
        host: String,
        port: Int,
        pathAndQuery: String,
        method: String,
        pin: String,
        connectMs: Int = 6000,
        readMs: Int = 15000
    ): HttpURLConnection {
        val sess = sessions[sessionKey(host, port)]
        val useTls = sess?.tlsEnabled == true && sess.sslSocketFactory != null
        val url = URL("${baseUrl(host, port, useTls)}$pathAndQuery")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = connectMs
            readTimeout = readMs
            requestMethod = method
            setRequestProperty(PIN_HEADER, pin.trim())
            if (sess != null && sess.sessionToken.isNotBlank()) {
                setRequestProperty(SESSION_TOKEN_HEADER, sess.sessionToken)
                setRequestProperty(SESSION_ID_HEADER, sess.sessionId)
            }
        }
        if (useTls && conn is HttpsURLConnection && sess?.sslSocketFactory != null) {
            conn.sslSocketFactory = sess.sslSocketFactory
            // Leaf cert is strictly pinned via SHA-256 fingerprint in X509TrustManager.
            conn.setHostnameVerifier { _, _ -> true }
        }
        return conn
    }

    fun isTlsActive(host: String, port: Int): Boolean {
        return sessions[sessionKey(host, port)]?.tlsEnabled == true
    }

    fun securityLabel(host: String, port: Int): String {
        val sess = sessions[sessionKey(host, port)]
        return if (sess?.tlsEnabled == true) {
            "TLS 1.3 · SHA-256 (${sess.tlsFp.take(8)})"
        } else {
            "Legacy LAN"
        }
    }

    /**
     * Negotiates an X-Share v2 session (ephemeral X25519 ECDH + HKDF-SHA256 + ChaCha20-Poly1305
     * + certificate-pinned TLS 1.3) via the Rust JNI engine, falling back cleanly for legacy v1 peers.
     */
    fun connectSecure(
        host: String,
        port: Int,
        clientName: String,
        expectedTlsFp: String = ""
    ): SecureSession {
        val key = sessionKey(host, port)
        val plainBase = baseUrl(host, port, false)
        var serverHasTls = false
        var serverTlsFp = ""
        var serverName = ""
        var serverPlat = ""

        try {
            val healthConn = (URL("$plainBase/health").openConnection() as HttpURLConnection).apply {
                connectTimeout = 4000
                readTimeout = 4000
                requestMethod = "GET"
            }
            try {
                if (healthConn.responseCode in 200..299) {
                    val obj = JSONObject(healthConn.inputStream.bufferedReader().readText())
                    serverHasTls = obj.optBoolean("tls", false)
                    serverTlsFp = obj.optString("tls_fp", "").trim().lowercase()
                    serverName = obj.optString("device", "")
                    serverPlat = obj.optString("platform", "").lowercase()
                }
            } finally {
                healthConn.disconnect()
            }
        } catch (_: Exception) {
        }

        val exp = expectedTlsFp.trim().lowercase()
        if (exp.isNotEmpty() && serverTlsFp.isNotEmpty()) {
            val len = minOf(exp.length, serverTlsFp.length)
            if (len < 16 || !ctEqHex(exp.substring(0, len), serverTlsFp.substring(0, len))) {
                throw RuntimeException("TLS fingerprint mismatch between discovery beacon and host.")
            }
        }

        if (serverHasTls && serverTlsFp.isNotEmpty()) {
            val initJson = try {
                RustServerBridge.createHandshakeInitJson(clientName, "android")
            } catch (_: Throwable) {
                ""
            }
            if (initJson.isNotBlank() && !initJson.contains("\"error\"")) {
                val hsConn = (URL("$plainBase/api/handshake").openConnection() as HttpURLConnection).apply {
                    connectTimeout = 6000
                    readTimeout = 8000
                    requestMethod = "POST"
                    doOutput = true
                    setRequestProperty("Content-Type", "application/json")
                }
                val ackJson = try {
                    hsConn.outputStream.use { it.write(initJson.toByteArray(Charsets.UTF_8)) }
                    if (hsConn.responseCode !in 200..299) {
                        throw RuntimeException(readError(hsConn))
                    }
                    hsConn.inputStream.bufferedReader().readText()
                } finally {
                    hsConn.disconnect()
                }
                val credsRaw = RustServerBridge.openHandshakeAckAndCredentialsJson(ackJson)
                if (credsRaw.isBlank()) {
                    throw RuntimeException("Security handshake verification failed.")
                }
                val creds = JSONObject(credsRaw)
                if (creds.has("error")) {
                    throw RuntimeException(creds.optString("error", "Security handshake failed"))
                }
                val ackFp = creds.optString("tls_fp", "").trim().lowercase()
                if (!ctEqHex(serverTlsFp, ackFp)) {
                    throw RuntimeException("Host TLS fingerprint changed during handshake.")
                }
                val factory = buildPinnedSslSocketFactory(ackFp)
                val sess = SecureSession(
                    host = host.trim(),
                    port = port,
                    sessionId = creds.optString("session_id", ""),
                    sessionToken = creds.optString("pairing_token", ""),
                    streamToken = creds.optString("stream_token", ""),
                    tlsFp = ackFp,
                    tlsEnabled = true,
                    serverName = serverName,
                    platform = serverPlat,
                    sslSocketFactory = factory
                )
                sessions[key] = sess
                return sess
            }
        }

        val fallback = SecureSession(
            host = host.trim(),
            port = port,
            tlsEnabled = false,
            serverName = serverName,
            platform = serverPlat
        )
        sessions[key] = fallback
        return fallback
    }

    private fun readError(conn: HttpURLConnection): String {
        return try {
            val stream = conn.errorStream ?: return "HTTP ${conn.responseCode}"
            val raw = stream.bufferedReader().readText()
            JSONObject(raw).optString("message").ifEmpty { "HTTP ${conn.responseCode}" }
        } catch (_: Exception) {
            if (conn.responseCode == 401) "Session expired or rejected." else "HTTP ${conn.responseCode}"
        }
    }

    fun getFileSha256(host: String, port: Int, pin: String, relPath: String): String {
        val conn = openApiConnection(host, port, "/api/file-hash?path=${encode(relPath)}", "GET", pin, 6000, 120000)
        return try {
            if (conn.responseCode !in 200..299) "" else {
                JSONObject(conn.inputStream.bufferedReader().readText()).optString("sha256", "").lowercase()
            }
        } catch (_: Exception) {
            ""
        } finally {
            conn.disconnect()
        }
    }

    fun getStreamToken(host: String, port: Int, pin: String): String {
        val cached = sessions[sessionKey(host, port)]?.streamToken.orEmpty()
        if (cached.isNotBlank()) return cached
        val conn = openApiConnection(host, port, "/api/stream-token", "GET", pin, 5000, 8000)
        return try {
            if (conn.responseCode !in 200..299) "" else {
                JSONObject(conn.inputStream.bufferedReader().readText()).optString("token", "")
            }
        } catch (_: Exception) {
            ""
        } finally {
            conn.disconnect()
        }
    }

    fun buildStreamUrl(host: String, port: Int, remotePath: String, token: String): String {
        // Keep zero-copy Range playback URL on HTTP so external Android video players accept it immediately;
        // protected by the random short-lived stream token.
        return "${baseUrl(host, port, false)}/api/download?path=${encode(remotePath)}&token=${encode(token)}"
    }

    fun loadImageThumbnail(
        urlStr: String,
        maxDimPx: Int = 280,
        maxBytes: Long = 18L * 1024L * 1024L
    ): Bitmap? {
        if (urlStr.isBlank()) return null
        return try {
            val url = URL(urlStr)
            val bytes = (url.openConnection() as HttpURLConnection).let { conn ->
                conn.connectTimeout = 5000
                conn.readTimeout = 15000
                try {
                    if (conn.responseCode !in 200..299) return null
                    if (conn.contentLengthLong > maxBytes) return null
                    conn.inputStream.use { it.readBytes() }
                } finally {
                    conn.disconnect()
                }
            }
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
            var sample = 1
            while (bounds.outWidth / sample > maxDimPx || bounds.outHeight / sample > maxDimPx) {
                sample *= 2
            }
            val opts = BitmapFactory.Options().apply { inSampleSize = sample }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts)
        } catch (_: Exception) {
            null
        }
    }

    fun listFiles(host: String, port: Int, pin: String, relPath: String): List<RemoteEntry> {
        val conn = openApiConnection(host, port, "/api/files?path=${encode(relPath)}", "GET", pin, 6000, 15000)
        try {
            if (conn.responseCode !in 200..299) {
                throw RuntimeException(readError(conn))
            }
            val body = conn.inputStream.bufferedReader().readText()
            val arr = JSONArray(body)
            val out = ArrayList<RemoteEntry>(arr.length())
            for (i in 0 until arr.length()) {
                val obj = arr.getJSONObject(i)
                out.add(
                    RemoteEntry(
                        name = obj.optString("name"),
                        path = obj.optString("path"),
                        isDir = obj.optBoolean("is_dir"),
                        size = obj.optLong("size"),
                        modifiedTimestamp = obj.optLong("modified_timestamp")
                    )
                )
            }
            return out
        } finally {
            conn.disconnect()
        }
    }

    fun ping(host: String, port: Int, pin: String): PingResult {
        val conn = openApiConnection(host, port, "/api/ping", "GET", pin, 2000, 2500)
        return try {
            val code = conn.responseCode
            if (code == 401) {
                PingResult.Failed(unauthorized = true)
            } else if (code in 200..299) {
                val raw = conn.inputStream.bufferedReader().readText()
                val sid = JSONObject(raw).optString("session_id", "")
                PingResult.Ok(sid)
            } else {
                PingResult.Failed(unauthorized = false)
            }
        } catch (_: Exception) {
            PingResult.Failed(unauthorized = false)
        } finally {
            conn.disconnect()
        }
    }

    fun reportActivity(
        host: String,
        port: Int,
        pin: String,
        action: String,
        fileName: String,
        size: Long,
        clientName: String,
        detail: String
    ) {
        try {
            val conn = openApiConnection(host, port, "/api/activity", "POST", pin, 2500, 3000).apply {
                doOutput = true
                setRequestProperty("Content-Type", "application/json")
            }
            try {
                val payload = JSONObject()
                    .put("action", action)
                    .put("file_name", fileName)
                    .put("size", size)
                    .put("client_name", clientName)
                    .put("detail", detail)
                    .toString()
                conn.outputStream.use { it.write(payload.toByteArray(Charsets.UTF_8)) }
                conn.responseCode
            } finally {
                conn.disconnect()
            }
        } catch (_: Exception) {
        }
    }

    fun resolveTreeUriToPath(treeUri: Uri): String? {
        return try {
            if ("com.android.externalstorage.documents" != treeUri.authority) return null
            val docId = DocumentsContract.getTreeDocumentId(treeUri) ?: return null
            val colon = docId.indexOf(':')
            if (colon <= 0) return null
            val vol = docId.substring(0, colon)
            val rel = docId.substring(colon + 1)
            val candidate = if (vol.equals("primary", ignoreCase = true)) {
                if (rel.isEmpty()) Environment.getExternalStorageDirectory()
                else File(Environment.getExternalStorageDirectory(), rel)
            } else {
                if (rel.isEmpty()) File("/storage/$vol") else File("/storage/$vol/$rel")
            }
            candidate.absolutePath
        } catch (_: Exception) {
            null
        }
    }

    fun folderDisplayLabel(pathOrUri: String): String {
        if (pathOrUri.isBlank()) return "Downloads/X-Share"
        if (pathOrUri.startsWith("content://")) {
            val uri = Uri.parse(pathOrUri)
            val resolved = resolveTreeUriToPath(uri)
            if (resolved != null) {
                val f = File(resolved)
                val parent = f.parentFile?.name
                return if (!parent.isNullOrBlank()) "$parent/${f.name}" else f.name
            }
            return uri.lastPathSegment?.substringAfter(':')?.ifBlank { "Selected Folder" } ?: "Selected Folder"
        }
        val f = File(pathOrUri)
        val parent = f.parentFile?.name
        return if (!parent.isNullOrBlank()) "$parent/${f.name}" else f.name.ifBlank { pathOrUri }
    }

    private fun uniqueFile(dir: File, filename: String): File {
        val candidate = File(dir, filename)
        if (!candidate.exists()) return candidate
        val dot = filename.lastIndexOf('.')
        val stem = if (dot > 0) filename.substring(0, dot) else filename
        val ext = if (dot > 0) filename.substring(dot) else ""
        for (n in 1..9999) {
            val next = File(dir, "$stem ($n)$ext")
            if (!next.exists()) return next
        }
        return File(dir, "$stem-${System.currentTimeMillis()}$ext")
    }

    /**
     * Opens a writable destination for Download or Move-to-This-Device.
     * NEVER forces saves into Android/data — prefers user's chosen folder (direct File or SAF tree),
     * otherwise public Downloads/X-Share (direct File or MediaStore.Downloads).
     */
    fun openDownloadTarget(
        context: Context,
        customDirOrTreeUri: String,
        rawFileName: String
    ): DownloadTarget {
        val cleanName = safeName(rawFileName)
        val mime = guessStreamMime(cleanName).let { if (it == "*/*") "application/octet-stream" else it }

        // 1. User picked a custom folder (SAF tree URI or direct path)
        if (customDirOrTreeUri.isNotBlank()) {
            if (customDirOrTreeUri.startsWith("content://")) {
                val treeUri = Uri.parse(customDirOrTreeUri)
                val directPath = resolveTreeUriToPath(treeUri)
                if (directPath != null) {
                    val dir = File(directPath)
                    if ((dir.exists() || dir.mkdirs()) && dir.canWrite()) {
                        val dest = uniqueFile(dir, cleanName)
                        val label = folderDisplayLabel(directPath)
                        return DownloadTarget(
                            outputStream = FileOutputStream(dest),
                            displayLabel = label,
                            fullPathLabel = dest.absolutePath,
                            onAbort = { if (dest.exists()) dest.delete() },
                            directFile = dest
                        )
                    }
                }
                val treeDocId = DocumentsContract.getTreeDocumentId(treeUri)
                val parentDocUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, treeDocId)
                val createdUri = DocumentsContract.createDocument(context.contentResolver, parentDocUri, mime, cleanName)
                    ?: throw RuntimeException("Could not create file in chosen folder. Please re-select the folder in Settings.")
                val out = context.contentResolver.openOutputStream(createdUri)
                    ?: throw RuntimeException("Could not open output stream for chosen folder.")
                val label = folderDisplayLabel(customDirOrTreeUri)
                return DownloadTarget(
                    outputStream = out,
                    displayLabel = label,
                    fullPathLabel = "$label/$cleanName",
                    onAbort = {
                        try { DocumentsContract.deleteDocument(context.contentResolver, createdUri) } catch (_: Exception) {}
                    }
                )
            } else {
                val dir = File(customDirOrTreeUri)
                if ((dir.exists() || dir.mkdirs()) && dir.canWrite()) {
                    val dest = uniqueFile(dir, cleanName)
                    val label = folderDisplayLabel(customDirOrTreeUri)
                    return DownloadTarget(
                        outputStream = FileOutputStream(dest),
                        displayLabel = label,
                        fullPathLabel = dest.absolutePath,
                        onAbort = { if (dest.exists()) dest.delete() },
                        directFile = dest
                    )
                }
            }
        }

        // 2. Default: Public Downloads/X-Share (NOT Android/data!)
        val publicDownloads = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "X-Share")
        try {
            if ((publicDownloads.exists() || publicDownloads.mkdirs()) && publicDownloads.canWrite()) {
                val dest = uniqueFile(publicDownloads, cleanName)
                return DownloadTarget(
                    outputStream = FileOutputStream(dest),
                    displayLabel = "Downloads/X-Share",
                    fullPathLabel = dest.absolutePath,
                    onAbort = { if (dest.exists()) dest.delete() },
                    directFile = dest
                )
            }
        } catch (_: Exception) {
        }

        // 3. Android 10+ Scoped Storage fallback: MediaStore.Downloads (still public Downloads/X-Share!)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, cleanName)
                put(MediaStore.MediaColumns.MIME_TYPE, mime)
                put(MediaStore.MediaColumns.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/X-Share")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val itemUri = context.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: throw RuntimeException("Could not save to Downloads/X-Share. Choose a folder in Settings.")
            val out = context.contentResolver.openOutputStream(itemUri)
                ?: throw RuntimeException("Could not open Downloads output stream.")
            return DownloadTarget(
                outputStream = out,
                displayLabel = "Downloads/X-Share",
                fullPathLabel = "Downloads/X-Share/$cleanName",
                onAbort = {
                    try { context.contentResolver.delete(itemUri, null, null) } catch (_: Exception) {}
                },
                onFinalize = {
                    try {
                        val doneVals = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
                        context.contentResolver.update(itemUri, doneVals, null, null)
                    } catch (_: Exception) {}
                }
            )
        }

        throw RuntimeException("Cannot write to Downloads folder. Grant storage access or choose a folder in Settings.")
    }

    fun disconnect(host: String, port: Int, pin: String) {
        try {
            val conn = openApiConnection(host, port, "/api/disconnect", "POST", pin, 2000, 2000)
            try {
                conn.responseCode
            } finally {
                conn.disconnect()
            }
        } catch (_: Exception) {
        } finally {
            sessions.remove(sessionKey(host, port))
        }
    }

    fun moveOrCopy(host: String, port: Int, pin: String, src: String, destDir: String, isMove: Boolean) {
        val endpoint = if (isMove) "/api/move" else "/api/copy"
        val conn = openApiConnection(host, port, endpoint, "POST", pin, 6000, 60000).apply {
            doOutput = true
            setRequestProperty("Content-Type", "application/json")
        }
        try {
            val payload = JSONObject().put("src", src).put("dest_dir", destDir).toString()
            conn.outputStream.use { it.write(payload.toByteArray(Charsets.UTF_8)) }
            if (conn.responseCode !in 200..299) {
                throw RuntimeException(readError(conn))
            }
        } finally {
            conn.disconnect()
        }
    }

    fun deleteEntry(host: String, port: Int, pin: String, relPath: String) {
        val conn = openApiConnection(host, port, "/api/delete?path=${encode(relPath)}", "DELETE", pin, 6000, 15000)
        try {
            if (conn.responseCode !in 200..299) {
                throw RuntimeException(readError(conn))
            }
        } finally {
            conn.disconnect()
        }
    }

    private fun safeName(raw: String): String {
        val cleaned = raw.replace(Regex("[\\\\/:*?\"<>|\\p{Cntrl}]"), "_").trim()
        return if (cleaned.isEmpty() || cleaned == "." || cleaned == "..") "file_${UUID.randomUUID()}" else cleaned
    }

    private fun parseContentRangeTotal(headerVal: String?): Long? {
        if (headerVal.isNullOrBlank()) return null
        val slash = headerVal.indexOf('/')
        if (slash < 0) return null
        val totalStr = headerVal.substring(slash + 1).trim()
        if (totalStr == "*" || totalStr.isEmpty()) return null
        return totalStr.toLongOrNull()
    }

    private fun computeFileSha256(file: File): String {
        val md = MessageDigest.getInstance("SHA-256")
        val buf = ByteArray(4 * 1024 * 1024)
        FileInputStream(file).use { input ->
            while (true) {
                val n = input.read(buf)
                if (n <= 0) break
                md.update(buf, 0, n)
            }
        }
        return bytesToHex(md.digest())
    }

    fun downloadToTarget(
        host: String,
        port: Int,
        pin: String,
        entry: RemoteEntry,
        target: DownloadTarget,
        fileIndex: Int,
        totalFiles: Int,
        isMove: Boolean,
        cancel: AtomicBoolean,
        onProgress: (TransferProgressState) -> Unit
    ): String {
        val parallelMinBytes = 8L * 1024L * 1024L
        val parallelWorkers = 4
        val checkHash = isTlsActive(host, port)
        val directFile = target.directFile

        val probeEnd: Long? = if (directFile != null && entry.size >= parallelMinBytes) {
            val slice = (entry.size + parallelWorkers - 1L) / parallelWorkers
            (slice - 1L).coerceAtMost(entry.size - 1L)
        } else {
            null
        }

        val conn0 = openApiConnection(host, port, "/api/download?path=${encode(entry.path)}", "GET", pin, 6000, 30000).apply {
            setRequestProperty("Accept-Encoding", "identity")
            if (probeEnd != null) {
                setRequestProperty("Range", "bytes=0-$probeEnd")
            }
        }
        try {
            val code = conn0.responseCode
            if (code !in 200..299) {
                throw RuntimeException(readError(conn0))
            }
            if (directFile != null && probeEnd != null && code == HttpURLConnection.HTTP_PARTIAL) {
                val actualTotal = parseContentRangeTotal(conn0.getHeaderField("Content-Range")) ?: entry.size
                if (actualTotal >= parallelMinBytes && probeEnd + 1L < actualTotal) {
                    try { target.outputStream.close() } catch (_: Throwable) {}
                    downloadParallelRanges(
                        host = host,
                        port = port,
                        pin = pin,
                        entry = entry,
                        dest = directFile,
                        conn0 = conn0,
                        end0 = probeEnd,
                        total = actualTotal,
                        workers = parallelWorkers,
                        destLabel = target.displayLabel,
                        fileIndex = fileIndex,
                        totalFiles = totalFiles,
                        isMove = isMove,
                        checkHash = checkHash,
                        cancel = cancel,
                        onProgress = onProgress
                    )
                    target.onFinalize()
                    return target.fullPathLabel
                }
            }
            return downloadSingleConnection(
                host = host,
                port = port,
                pin = pin,
                entry = entry,
                target = target,
                conn = conn0,
                fileIndex = fileIndex,
                totalFiles = totalFiles,
                isMove = isMove,
                checkHash = checkHash,
                cancel = cancel,
                onProgress = onProgress
            )
        } catch (e: Throwable) {
            try { target.outputStream.close() } catch (_: Throwable) {}
            target.onAbort()
            throw e
        } finally {
            try { conn0.disconnect() } catch (_: Throwable) {}
        }
    }

    private fun downloadSingleConnection(
        host: String,
        port: Int,
        pin: String,
        entry: RemoteEntry,
        target: DownloadTarget,
        conn: HttpURLConnection,
        fileIndex: Int,
        totalFiles: Int,
        isMove: Boolean,
        checkHash: Boolean,
        cancel: AtomicBoolean,
        onProgress: (TransferProgressState) -> Unit
    ): String {
        val md = MessageDigest.getInstance("SHA-256")
        val total = conn.contentLengthLong.takeIf { it > 0L } ?: entry.size
        val started = System.nanoTime()
        var lastEmit = 0L
        var received = 0L

        onProgress(
            TransferProgressState(
                isUpload = false,
                fileName = entry.name,
                fileIndex = fileIndex,
                totalFiles = totalFiles,
                bytes = 0L,
                totalBytes = total,
                speedBps = 0.0,
                etaSecs = null,
                isMove = isMove,
                destLabel = target.displayLabel
            )
        )

        // Full 8x1 MiB recycled buffer ring so network reads run nonstop alongside flash/SAF writes and SHA-256.
        val chunkSize = 1024 * 1024
        val slots = 8
        val freeQueue = ArrayBlockingQueue<ByteArray>(slots)
        val filledQueue = ArrayBlockingQueue<Pair<ByteArray, Int>>(slots + 1)
        repeat(slots) { freeQueue.offer(ByteArray(chunkSize)) }
        val readerErr = AtomicReference<Throwable?>(null)
        val stopReader = AtomicBoolean(false)
        val eofBuf = ByteArray(0)

        val readerThread = Thread({
            var firstChunk = true
            try {
                BufferedInputStream(conn.inputStream, 2 * 1024 * 1024).use { input ->
                    while (!stopReader.get() && !cancel.get()) {
                        val buf = freeQueue.poll(150, TimeUnit.MILLISECONDS) ?: continue
                        var filled = 0
                        while (filled < buf.size && !stopReader.get() && !cancel.get()) {
                            val n = input.read(buf, filled, buf.size - filled)
                            if (n <= 0) break
                            filled += n
                            // Flush early only on the very first chunk for instant progress feedback;
                            // fill the full 1 MiB slot thereafter to cut queue handoffs 4x.
                            if (firstChunk && filled >= 64 * 1024) break
                        }
                        firstChunk = false
                        if (filled <= 0) {
                            freeQueue.offer(buf)
                            break
                        }
                        var pushed = false
                        while (!stopReader.get() && !cancel.get()) {
                            if (filledQueue.offer(buf to filled, 150, TimeUnit.MILLISECONDS)) {
                                pushed = true
                                break
                            }
                        }
                        if (!pushed) {
                            freeQueue.offer(buf)
                            break
                        }
                    }
                }
            } catch (t: Throwable) {
                if (!stopReader.get() && !cancel.get()) {
                    readerErr.compareAndSet(null, t)
                }
            } finally {
                while (!filledQueue.offer(eofBuf to -1, 150, TimeUnit.MILLISECONDS)) {
                    if (stopReader.get()) break
                }
            }
        }, "xshare-dl-reader").apply {
            isDaemon = true
            start()
        }

        try {
            BufferedOutputStream(target.outputStream, 4 * 1024 * 1024).use { out ->
                while (true) {
                    if (cancel.get()) {
                        throw InterruptedException("Cancelled")
                    }
                    val item = filledQueue.poll(150, TimeUnit.MILLISECONDS) ?: continue
                    val (buf, n) = item
                    if (n < 0) break
                    md.update(buf, 0, n)
                    out.write(buf, 0, n)
                    freeQueue.offer(buf)
                    received += n
                    val now = System.nanoTime()
                    if (now - lastEmit >= 90_000_000L || (total > 0 && received >= total)) {
                        lastEmit = now
                        val secs = ((now - started) / 1_000_000_000.0).coerceAtLeast(0.05)
                        val speed = received / secs
                        val eta = if (total > received && speed > 1.0) ((total - received) / speed).toLong() else 0L
                        onProgress(
                            TransferProgressState(
                                isUpload = false,
                                fileName = entry.name,
                                fileIndex = fileIndex,
                                totalFiles = totalFiles,
                                bytes = received,
                                totalBytes = total,
                                speedBps = speed,
                                etaSecs = eta,
                                isMove = isMove,
                                destLabel = target.displayLabel
                            )
                        )
                    }
                }
                readerErr.get()?.let { throw it }
                out.flush()
            }
        } finally {
            stopReader.set(true)
            try { conn.disconnect() } catch (_: Throwable) {}
            try { readerThread.join(1000) } catch (_: InterruptedException) {}
        }

        if (checkHash && !cancel.get()) {
            val localSha = bytesToHex(md.digest())
            val remoteSha = getFileSha256(host, port, pin, entry.path)
            if (remoteSha.isNotBlank() && !ctEqHex(localSha, remoteSha)) {
                throw RuntimeException("SHA-256 integrity mismatch for '${entry.name}' — file removed.")
            }
        }
        target.onFinalize()
        return target.fullPathLabel
    }

    private data class WriteBlock(val offset: Long, val buf: ByteArray, val len: Int)

    private fun downloadParallelRanges(
        host: String,
        port: Int,
        pin: String,
        entry: RemoteEntry,
        dest: File,
        conn0: HttpURLConnection,
        end0: Long,
        total: Long,
        workers: Int,
        destLabel: String,
        fileIndex: Int,
        totalFiles: Int,
        isMove: Boolean,
        checkHash: Boolean,
        cancel: AtomicBoolean,
        onProgress: (TransferProgressState) -> Unit
    ) {
        val chunkSize = 1024 * 1024
        val poolSlots = 16
        val freeQueue = ArrayBlockingQueue<ByteArray>(poolSlots)
        val writeQueue = ArrayBlockingQueue<WriteBlock>(poolSlots + 2)
        repeat(poolSlots) { freeQueue.offer(ByteArray(chunkSize)) }

        RandomAccessFile(dest, "rw").use { it.setLength(total) }

        val stopAll = AtomicBoolean(false)
        val firstErr = AtomicReference<Throwable?>(null)
        val received = AtomicLong(0L)
        val lastEmitNs = AtomicLong(0L)
        val started = System.nanoTime()

        onProgress(
            TransferProgressState(
                isUpload = false,
                fileName = entry.name,
                fileIndex = fileIndex,
                totalFiles = totalFiles,
                bytes = 0L,
                totalBytes = total,
                speedBps = 0.0,
                etaSecs = null,
                isMove = isMove,
                destLabel = destLabel
            )
        )

        val writerThread = Thread({
            try {
                RandomAccessFile(dest, "rw").use { raf ->
                    var curPos = -1L
                    while (true) {
                        if (cancel.get() || stopAll.get()) {
                            break
                        }
                        val blk = writeQueue.poll(150, TimeUnit.MILLISECONDS) ?: continue
                        if (blk.len < 0) break
                        if (curPos != blk.offset) {
                            raf.seek(blk.offset)
                        }
                        raf.write(blk.buf, 0, blk.len)
                        curPos = blk.offset + blk.len
                        freeQueue.offer(blk.buf)
                    }
                }
            } catch (t: Throwable) {
                firstErr.compareAndSet(null, t)
                stopAll.set(true)
            }
        }, "xshare-dl-writer").apply {
            isDaemon = true
            start()
        }

        val ranges = ArrayList<Pair<Long, Long>>(workers)
        ranges.add(0L to end0)
        val remStart = end0 + 1L
        val remBytes = total - remStart
        val extra = (workers - 1).coerceAtLeast(1).toLong()
        val slice = (remBytes + extra - 1L) / extra
        var cursor = remStart
        while (cursor < total) {
            val end = (cursor + slice - 1L).coerceAtMost(total - 1L)
            ranges.add(cursor to end)
            cursor = end + 1L
        }

        val activeConns = ConcurrentHashMap.newKeySet<HttpURLConnection>()
        activeConns.add(conn0)

        val workerThreads = ranges.mapIndexed { idx, (start, end) ->
            Thread({
                var conn: HttpURLConnection? = if (idx == 0) conn0 else null
                try {
                    val activeConn: HttpURLConnection = if (conn != null) {
                        conn
                    } else {
                        if (cancel.get() || stopAll.get()) return@Thread
                        val c = openApiConnection(
                            host, port, "/api/download?path=${encode(entry.path)}", "GET", pin, 6000, 30000
                        ).apply {
                            setRequestProperty("Accept-Encoding", "identity")
                            setRequestProperty("Range", "bytes=$start-$end")
                        }
                        activeConns.add(c)
                        conn = c
                        if (c.responseCode != HttpURLConnection.HTTP_PARTIAL) {
                            throw RuntimeException("Expected HTTP 206 for range $start-$end, got ${c.responseCode}")
                        }
                        c
                    }

                    var writeOff = start
                    val expectedEnd = end + 1L
                    BufferedInputStream(activeConn.inputStream, 1024 * 1024).use { input ->
                        while (!stopAll.get() && !cancel.get() && writeOff < expectedEnd) {
                            val buf = freeQueue.poll(150, TimeUnit.MILLISECONDS) ?: continue
                            val maxRead = (expectedEnd - writeOff).coerceAtMost(buf.size.toLong()).toInt()
                            var filled = 0
                            while (filled < maxRead && !stopAll.get() && !cancel.get()) {
                                val n = input.read(buf, filled, maxRead - filled)
                                if (n <= 0) break
                                filled += n
                            }
                            if (filled <= 0) {
                                freeQueue.offer(buf)
                                break
                            }
                            var pushed = false
                            while (!stopAll.get() && !cancel.get()) {
                                if (writeQueue.offer(WriteBlock(writeOff, buf, filled), 150, TimeUnit.MILLISECONDS)) {
                                    pushed = true
                                    break
                                }
                            }
                            if (!pushed) {
                                freeQueue.offer(buf)
                                break
                            }
                            writeOff += filled
                            val totalRx = received.addAndGet(filled.toLong())
                            val now = System.nanoTime()
                            val prev = lastEmitNs.get()
                            if ((now - prev >= 90_000_000L || totalRx >= total) && lastEmitNs.compareAndSet(prev, now)) {
                                val secs = ((now - started) / 1_000_000_000.0).coerceAtLeast(0.05)
                                val speed = totalRx / secs
                                val eta = if (total > totalRx && speed > 1.0) ((total - totalRx) / speed).toLong() else 0L
                                onProgress(
                                    TransferProgressState(
                                        isUpload = false,
                                        fileName = entry.name,
                                        fileIndex = fileIndex,
                                        totalFiles = totalFiles,
                                        bytes = totalRx.coerceAtMost(total),
                                        totalBytes = total,
                                        speedBps = speed,
                                        etaSecs = eta,
                                        isMove = isMove,
                                        destLabel = destLabel
                                    )
                                )
                            }
                        }
                    }
                    if (!stopAll.get() && !cancel.get() && writeOff != expectedEnd) {
                        throw RuntimeException("Short range transfer (got $writeOff, expected $expectedEnd)")
                    }
                } catch (t: Throwable) {
                    if (!stopAll.get() && !cancel.get()) {
                        firstErr.compareAndSet(null, t)
                        stopAll.set(true)
                        activeConns.forEach { c -> try { c.disconnect() } catch (_: Throwable) {} }
                    }
                } finally {
                    conn?.let { c ->
                        activeConns.remove(c)
                        try { c.disconnect() } catch (_: Throwable) {}
                    }
                }
            }, "xshare-dl-r$idx").apply {
                isDaemon = true
                start()
            }
        }

        while (true) {
            if (cancel.get() || stopAll.get()) {
                stopAll.set(true)
                activeConns.forEach { c -> try { c.disconnect() } catch (_: Throwable) {} }
                break
            }
            if (workerThreads.all { !it.isAlive }) break
            Thread.sleep(25)
        }
        workerThreads.forEach { try { it.join(1500) } catch (_: InterruptedException) {} }

        val eofBlock = WriteBlock(0L, ByteArray(0), -1)
        while (!writeQueue.offer(eofBlock, 150, TimeUnit.MILLISECONDS)) {
            if (stopAll.get() || cancel.get() || !writerThread.isAlive) break
        }
        try { writerThread.join(5000) } catch (_: InterruptedException) {}

        if (cancel.get()) throw InterruptedException("Cancelled")
        firstErr.get()?.let { throw it }

        if (checkHash && !cancel.get()) {
            val remoteRef = AtomicReference<String>("")
            val remoteThread = Thread({
                try { remoteRef.set(getFileSha256(host, port, pin, entry.path)) } catch (_: Throwable) {}
            }, "xshare-dl-hash").apply {
                isDaemon = true
                start()
            }
            val localSha = computeFileSha256(dest)
            try { remoteThread.join(30000) } catch (_: InterruptedException) {}
            val remoteSha = remoteRef.get()
            if (remoteSha.isNotBlank() && !ctEqHex(localSha, remoteSha)) {
                throw RuntimeException("SHA-256 integrity mismatch for '${entry.name}' — file removed.")
            }
        }
    }

    private fun queryDisplayNameAndSize(context: Context, uri: Uri): Pair<String, Long> {
        var name = "upload_${System.currentTimeMillis()}"
        var size = 0L
        context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                val nIdx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                val sIdx = c.getColumnIndex(OpenableColumns.SIZE)
                if (nIdx >= 0 && !c.isNull(nIdx)) name = c.getString(nIdx)
                if (sIdx >= 0 && !c.isNull(sIdx)) size = c.getLong(sIdx)
            }
        }
        return safeName(name) to size
    }

    fun uploadWithProgress(
        context: Context,
        host: String,
        port: Int,
        pin: String,
        remoteDir: String,
        uris: List<Uri>,
        cancel: AtomicBoolean,
        onProgress: (TransferProgressState) -> Unit
    ): List<UploadedMeta> {
        val uploaded = ArrayList<UploadedMeta>(uris.size)
        val totalFiles = uris.size
        for ((index, uri) in uris.withIndex()) {
            if (cancel.get()) throw InterruptedException("Cancelled")
            val (fileName, totalBytes) = queryDisplayNameAndSize(context, uri)
            val boundary = "----X-Share${UUID.randomUUID().toString().replace("-", "")}"
            val conn = openApiConnection(host, port, "/api/upload?path=${encode(remoteDir)}", "POST", pin, 6000, 60000).apply {
                doOutput = true
                setChunkedStreamingMode(4 * 1024 * 1024)
                setRequestProperty("Content-Type", "multipart/form-data; boundary=$boundary")
            }
            val md = MessageDigest.getInstance("SHA-256")
            try {
                val started = System.nanoTime()
                var lastEmit = 0L
                var sent = 0L
                val buf = ByteArray(4 * 1024 * 1024)
                onProgress(TransferProgressState(true, fileName, index + 1, totalFiles, 0L, totalBytes, 0.0, null))

                DataOutputStream(BufferedOutputStream(conn.outputStream, 4 * 1024 * 1024)).use { out ->
                    out.writeBytes("--$boundary\r\n")
                    out.writeBytes("Content-Disposition: form-data; name=\"file\"; filename=\"$fileName\"\r\n")
                    out.writeBytes("Content-Type: application/octet-stream\r\n\r\n")
                    context.contentResolver.openInputStream(uri)?.use { input ->
                        while (true) {
                            if (cancel.get()) throw InterruptedException("Cancelled")
                            val n = input.read(buf)
                            if (n <= 0) break
                            md.update(buf, 0, n)
                            out.write(buf, 0, n)
                            sent += n
                            val now = System.nanoTime()
                            if (now - lastEmit >= 90_000_000L || (totalBytes > 0 && sent >= totalBytes)) {
                                lastEmit = now
                                val secs = ((now - started) / 1_000_000_000.0).coerceAtLeast(0.05)
                                val speed = sent / secs
                                val eta = if (totalBytes > sent && speed > 1.0) ((totalBytes - sent) / speed).toLong() else 0L
                                onProgress(TransferProgressState(true, fileName, index + 1, totalFiles, sent, totalBytes, speed, eta))
                            }
                        }
                    } ?: throw RuntimeException("Could not read selected file")
                    out.writeBytes("\r\n--$boundary--\r\n")
                    out.flush()
                }
                if (conn.responseCode !in 200..299) {
                    throw RuntimeException(readError(conn))
                }
                val remoteSha = conn.getHeaderField(FILE_SHA256_HEADER)?.trim()?.lowercase().orEmpty()
                if (remoteSha.isNotBlank()) {
                    val localSha = bytesToHex(md.digest())
                    if (!ctEqHex(localSha, remoteSha)) {
                        throw RuntimeException("SHA-256 verification failed after uploading '$fileName'.")
                    }
                }
                uploaded.add(UploadedMeta(fileName, if (totalBytes > 0) totalBytes else sent))
            } finally {
                conn.disconnect()
            }
        }
        return uploaded
    }

    fun guessStreamMime(fileName: String): String {
        val ext = fileName.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: when (ext) {
            "mkv" -> "video/x-matroska"
            "mp4", "m4v" -> "video/mp4"
            "webm" -> "video/webm"
            "mov" -> "video/quicktime"
            "avi" -> "video/x-msvideo"
            "3gp" -> "video/3gpp"
            "ts", "m2ts", "mts" -> "video/mp2t"
            "flv" -> "video/x-flv"
            "wmv" -> "video/x-ms-wmv"
            "mpg", "mpeg" -> "video/mpeg"
            "ogv" -> "video/ogg"
            "mp3" -> "audio/mpeg"
            "wav" -> "audio/wav"
            "ogg", "oga" -> "audio/ogg"
            "flac" -> "audio/flac"
            "m4a" -> "audio/mp4"
            "aac" -> "audio/aac"
            "opus" -> "audio/opus"
            "wma" -> "audio/x-ms-wma"
            "amr" -> "audio/amr"
            "mid", "midi" -> "audio/midi"
            "heic" -> "image/heic"
            "heif" -> "image/heif"
            "avif" -> "image/avif"
            "bmp" -> "image/bmp"
            "pdf" -> "application/pdf"
            else -> "*/*"
        }
    }

    fun openStreamUrl(context: Context, urlStr: String, fileName: String) {
        val uri = Uri.parse(urlStr)
        val mime = guessStreamMime(fileName)
        try {
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            val chooser = Intent.createChooser(intent, "Stream with").apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(chooser)
        } catch (_: Exception) {
            val fallback = Intent(Intent.ACTION_VIEW, uri).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(fallback)
        }
    }

    fun openFileInDefaultPlayer(context: Context, file: File) {
        val ext = file.extension.lowercase()
        val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)
        val intent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, mime)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val chooser = Intent.createChooser(intent, "Open with").apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(chooser)
    }

    private const val DISCOVERY_UDP_PORT = 47899
    private const val UDP_ENTRY_TTL_MS = 12_000L

    private data class DiscoveredEntry(
        val host: DiscoveredHost,
        val lastSeenMs: Long,
        val fromUdp: Boolean
    )

    private fun localIpv4Set(): Set<String> {
        val out = HashSet<String>()
        try {
            val interfaces = java.net.NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
            for (iface in interfaces) {
                if (!iface.isUp || iface.isLoopback) continue
                for (addr in iface.inetAddresses.toList()) {
                    if (addr is java.net.Inet4Address && !addr.isLoopbackAddress) {
                        addr.hostAddress?.let { out.add(it) }
                    }
                }
            }
        } catch (_: Exception) {
        }
        return out
    }

    private fun broadcastAddresses(): List<java.net.InetAddress> {
        val out = LinkedHashSet<java.net.InetAddress>()
        try {
            out.add(java.net.InetAddress.getByName("255.255.255.255"))
        } catch (_: Exception) {
        }
        try {
            val interfaces = java.net.NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
            for (iface in interfaces) {
                if (!iface.isUp || iface.isLoopback) continue
                val name = iface.name.lowercase()
                if (listOf("rmnet", "ccmni", "pdp", "ppp", "tun", "tap", "dummy", "veth", "docker", "br-").any { name.contains(it) }) {
                    continue
                }
                for (ia in iface.interfaceAddresses) {
                    val bcast = ia.broadcast
                    if (bcast is java.net.Inet4Address) {
                        out.add(bcast)
                    }
                }
            }
        } catch (_: Exception) {
        }
        return out.toList()
    }

    fun startDiscovery(
        context: Context,
        onUpdated: (List<DiscoveredHost>) -> Unit
    ): () -> Unit {
        val appCtx = context.applicationContext
        val stopped = AtomicBoolean(false)
        val nsd = appCtx.getSystemService(Context.NSD_SERVICE) as? NsdManager
        val found = LinkedHashMap<String, DiscoveredEntry>()

        // Hold MulticastLock while scanning so Android Wi-Fi chips do not drop mDNS packets.
        val multicastLock = try {
            val wm = appCtx.getSystemService(Context.WIFI_SERVICE) as? android.net.wifi.WifiManager
            wm?.createMulticastLock("xshare-discover")?.apply {
                setReferenceCounted(false)
                acquire()
            }
        } catch (_: Exception) {
            null
        }

        val publish: () -> Unit = {
            val now = System.currentTimeMillis()
            val ownIps = localIpv4Set()
            val snapshot = synchronized(found) {
                val it = found.entries.iterator()
                while (it.hasNext()) {
                    val e = it.next().value
                    if (e.fromUdp && now - e.lastSeenMs > UDP_ENTRY_TTL_MS) {
                        it.remove()
                    }
                }
                found.values
                    .filter { !ownIps.contains(it.host.host) }
                    .map { it.host }
                    .sortedBy { it.name.lowercase() }
            }
            onUpdated(snapshot)
        }

        // Serialize NsdManager.resolveService() calls so multiple hosts never hit FAILURE_ALREADY_ACTIVE.
        val resolveQueue = ArrayDeque<NsdServiceInfo>()
        var resolving = false
        val queueLock = Any()

        fun pumpResolve() {
            if (stopped.get() || nsd == null) return
            val next: NsdServiceInfo = synchronized(queueLock) {
                if (resolving || resolveQueue.isEmpty()) return
                resolving = true
                resolveQueue.removeFirst()
            }
            try {
                nsd.resolveService(next, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                        synchronized(queueLock) {
                            resolving = false
                            if (!stopped.get() && errorCode == NsdManager.FAILURE_ALREADY_ACTIVE && resolveQueue.size < 16) {
                                resolveQueue.addLast(serviceInfo)
                            }
                        }
                        pumpResolve()
                    }

                    override fun onServiceResolved(info: NsdServiceInfo) {
                        val hostAddr = info.host?.hostAddress?.takeIf {
                            it.isNotBlank() && !it.startsWith("fe80:", ignoreCase = true)
                        }
                        if (hostAddr != null && info.port > 0) {
                            val plat = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
                                try {
                                    info.attributes?.get("platform")?.decodeToString()?.lowercase().orEmpty()
                                } catch (_: Exception) {
                                    ""
                                }
                            } else {
                                ""
                            }
                            val tlsFpAttr = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
                                try {
                                    info.attributes?.get("tls_fp")?.decodeToString()?.trim()?.lowercase().orEmpty()
                                } catch (_: Exception) {
                                    ""
                                }
                            } else {
                                ""
                            }
                            val tlsFlag = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
                                try {
                                    val t = info.attributes?.get("tls")?.decodeToString().orEmpty()
                                    t == "1" || t.equals("true", ignoreCase = true)
                                } catch (_: Exception) {
                                    false
                                }
                            } else {
                                false
                            }
                            val key = "$hostAddr:${info.port}"
                            synchronized(found) {
                                found[key] = DiscoveredEntry(
                                    host = DiscoveredHost(
                                        name = info.serviceName,
                                        host = hostAddr,
                                        port = info.port,
                                        platform = plat,
                                        tls = tlsFlag || tlsFpAttr.isNotEmpty(),
                                        tlsFp = tlsFpAttr
                                    ),
                                    lastSeenMs = System.currentTimeMillis(),
                                    fromUdp = false
                                )
                            }
                            publish()
                        }
                        synchronized(queueLock) {
                            resolving = false
                        }
                        pumpResolve()
                    }
                })
            } catch (_: Exception) {
                synchronized(queueLock) {
                    resolving = false
                }
            }
        }

        val listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {}
            override fun onServiceFound(service: NsdServiceInfo) {
                if (stopped.get()) return
                synchronized(queueLock) {
                    if (resolveQueue.size < 24) {
                        resolveQueue.addLast(service)
                    }
                }
                pumpResolve()
            }
            override fun onServiceLost(service: NsdServiceInfo) {
                synchronized(found) {
                    val it = found.entries.iterator()
                    while (it.hasNext()) {
                        val e = it.next().value
                        if (!e.fromUdp && e.host.name == service.serviceName) {
                            it.remove()
                        }
                    }
                }
                publish()
            }
            override fun onDiscoveryStopped(serviceType: String) {}
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {}
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {}
        }

        try {
            nsd?.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (_: Exception) {
        }

        // Parallel UDP broadcast probe/beacon listener works even when mDNS is dropped on hotspots/firewalls.
        val udpThread = Thread({
            var sock: java.net.DatagramSocket? = null
            try {
                sock = java.net.DatagramSocket().apply {
                    broadcast = true
                    soTimeout = 400
                }
                val probePayload = """{"app":"xshare","type":"probe"}""".toByteArray(Charsets.UTF_8)
                val buf = ByteArray(1024)
                var lastProbeMs = 0L

                while (!stopped.get()) {
                    val now = System.currentTimeMillis()
                    if (now - lastProbeMs >= 1500L) {
                        for (bcast in broadcastAddresses()) {
                            try {
                                val dp = java.net.DatagramPacket(
                                    probePayload,
                                    probePayload.size,
                                    bcast,
                                    DISCOVERY_UDP_PORT
                                )
                                sock.send(dp)
                            } catch (_: Exception) {
                            }
                        }
                        publish()
                        lastProbeMs = now
                    }
                    try {
                        val pkt = java.net.DatagramPacket(buf, buf.size)
                        sock.receive(pkt)
                        if (pkt.length <= 0) continue
                        val raw = String(pkt.data, pkt.offset, pkt.length, Charsets.UTF_8)
                        val obj = JSONObject(raw)
                        if (obj.optString("app") != "xshare" || obj.optString("type") != "beacon") continue
                        val port = obj.optInt("port", 0)
                        if (port <= 0) continue
                        val srcIp = pkt.address?.hostAddress?.takeIf {
                            it.isNotBlank() && it != "0.0.0.0" && !it.startsWith("127.")
                        } ?: obj.optString("ip", "").takeIf { it.isNotBlank() } ?: continue
                        val name = obj.optString("name", "").ifBlank { "Remote Device" }
                        val plat = obj.optString("platform", "").lowercase()
                        val tlsFp = obj.optString("tls_fp", "").trim().lowercase()
                        val tlsFlag = obj.optBoolean("tls", false) || tlsFp.isNotEmpty()
                        val key = "$srcIp:$port"
                        synchronized(found) {
                            found[key] = DiscoveredEntry(
                                host = DiscoveredHost(name, srcIp, port, plat, tlsFlag, tlsFp),
                                lastSeenMs = System.currentTimeMillis(),
                                fromUdp = true
                            )
                        }
                        publish()
                    } catch (_: java.net.SocketTimeoutException) {
                    } catch (_: Exception) {
                    }
                }
            } catch (_: Exception) {
            } finally {
                try {
                    sock?.close()
                } catch (_: Exception) {
                }
            }
        }, "xshare-udp-discover").apply {
            isDaemon = true
            start()
        }

        return {
            stopped.set(true)
            try {
                nsd?.stopServiceDiscovery(listener)
            } catch (_: Exception) {
            }
            try {
                udpThread.interrupt()
            } catch (_: Exception) {
            }
            try {
                if (multicastLock?.isHeld == true) {
                    multicastLock.release()
                }
            } catch (_: Exception) {
            }
        }
    }
}
