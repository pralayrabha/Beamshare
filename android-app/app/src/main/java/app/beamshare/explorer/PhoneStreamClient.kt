package app.beamshare.explorer

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.core.content.FileProvider
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.net.URLEncoder
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean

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
    val platform: String = ""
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
    val etaSecs: Long?
)

object PhoneStreamClient {
    private const val SERVICE_TYPE = "_phonestream._tcp."
    private const val PIN_HEADER = "X-Auth-Pin"

    private fun baseUrl(host: String, port: Int): String {
        val clean = host.trim().trimEnd('/')
        return if (clean.startsWith("http://") || clean.startsWith("https://")) clean else "http://$clean:$port"
    }

    private fun encode(v: String): String = URLEncoder.encode(v, "UTF-8")

    private fun readError(conn: HttpURLConnection): String {
        return try {
            val stream = conn.errorStream ?: return "HTTP ${conn.responseCode}"
            val raw = stream.bufferedReader().readText()
            JSONObject(raw).optString("message").ifEmpty { "HTTP ${conn.responseCode}" }
        } catch (_: Exception) {
            if (conn.responseCode == 401) "Invalid PIN." else "HTTP ${conn.responseCode}"
        }
    }

    fun getStreamToken(host: String, port: Int, pin: String): String {
        val url = URL("${baseUrl(host, port)}/api/stream-token")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = 5000
            readTimeout = 8000
            requestMethod = "GET"
            setRequestProperty(PIN_HEADER, pin.trim())
        }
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
        return "${baseUrl(host, port)}/api/download?path=${encode(remotePath)}&token=${encode(token)}"
    }

    fun loadImageThumbnail(urlStr: String, maxDimPx: Int = 280): Bitmap? {
        if (urlStr.isBlank()) return null
        return try {
            val url = URL(urlStr)
            val bytes = (url.openConnection() as HttpURLConnection).let { conn ->
                conn.connectTimeout = 4000
                conn.readTimeout = 8000
                try {
                    if (conn.responseCode !in 200..299) return null
                    if (conn.contentLengthLong > 18L * 1024L * 1024L) return null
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
        val url = URL("${baseUrl(host, port)}/api/files?path=${encode(relPath)}")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = 6000
            readTimeout = 15000
            requestMethod = "GET"
            setRequestProperty(PIN_HEADER, pin.trim())
        }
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

    fun disconnect(host: String, port: Int, pin: String) {
        try {
            val url = URL("${baseUrl(host, port)}/api/disconnect")
            val conn = (url.openConnection() as HttpURLConnection).apply {
                connectTimeout = 2000
                readTimeout = 2000
                requestMethod = "POST"
                setRequestProperty(PIN_HEADER, pin.trim())
            }
            try {
                conn.responseCode
            } finally {
                conn.disconnect()
            }
        } catch (_: Exception) {
        }
    }

    fun moveOrCopy(host: String, port: Int, pin: String, src: String, destDir: String, isMove: Boolean) {
        val endpoint = if (isMove) "/api/move" else "/api/copy"
        val url = URL("${baseUrl(host, port)}$endpoint")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = 6000
            readTimeout = 60000
            requestMethod = "POST"
            doOutput = true
            setRequestProperty(PIN_HEADER, pin.trim())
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
        val url = URL("${baseUrl(host, port)}/api/delete?path=${encode(relPath)}")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = 6000
            readTimeout = 15000
            requestMethod = "DELETE"
            setRequestProperty(PIN_HEADER, pin.trim())
        }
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

    fun downloadWithProgress(
        host: String,
        port: Int,
        pin: String,
        entry: RemoteEntry,
        destDir: File,
        cancel: AtomicBoolean,
        onProgress: (TransferProgressState) -> Unit
    ): File {
        if (!destDir.exists()) destDir.mkdirs()
        val destFile = File(destDir, safeName(entry.name))
        val url = URL("${baseUrl(host, port)}/api/download?path=${encode(entry.path)}")
        val conn = (url.openConnection() as HttpURLConnection).apply {
            connectTimeout = 6000
            readTimeout = 30000
            requestMethod = "GET"
            setRequestProperty(PIN_HEADER, pin.trim())
        }
        try {
            if (conn.responseCode !in 200..299) {
                throw RuntimeException(readError(conn))
            }
            val total = conn.contentLengthLong.takeIf { it > 0L } ?: entry.size
            val started = System.nanoTime()
            var lastEmit = 0L
            var received = 0L
            val buf = ByteArray(1024 * 1024)

            onProgress(TransferProgressState(false, entry.name, 1, 1, 0L, total, 0.0, null))

            BufferedInputStream(conn.inputStream, 2 * 1024 * 1024).use { input ->
                BufferedOutputStream(FileOutputStream(destFile), 2 * 1024 * 1024).use { out ->
                    while (true) {
                        if (cancel.get()) {
                            throw InterruptedException("Cancelled")
                        }
                        val n = input.read(buf)
                        if (n <= 0) break
                        out.write(buf, 0, n)
                        received += n
                        val now = System.nanoTime()
                        if (now - lastEmit >= 90_000_000L || (total > 0 && received >= total)) {
                            lastEmit = now
                            val secs = ((now - started) / 1_000_000_000.0).coerceAtLeast(0.05)
                            val speed = received / secs
                            val eta = if (total > received && speed > 1.0) ((total - received) / speed).toLong() else 0L
                            onProgress(TransferProgressState(false, entry.name, 1, 1, received, total, speed, eta))
                        }
                    }
                    out.flush()
                }
            }
            return destFile
        } catch (e: Throwable) {
            if (destFile.exists()) destFile.delete()
            throw e
        } finally {
            conn.disconnect()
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
            val boundary = "----PhoneStream${UUID.randomUUID().toString().replace("-", "")}"
            val url = URL("${baseUrl(host, port)}/api/upload?path=${encode(remoteDir)}")
            val conn = (url.openConnection() as HttpURLConnection).apply {
                connectTimeout = 6000
                readTimeout = 60000
                requestMethod = "POST"
                doOutput = true
                setChunkedStreamingMode(1024 * 1024)
                setRequestProperty(PIN_HEADER, pin.trim())
                setRequestProperty("Content-Type", "multipart/form-data; boundary=$boundary")
            }
            try {
                val started = System.nanoTime()
                var lastEmit = 0L
                var sent = 0L
                val buf = ByteArray(1024 * 1024)
                onProgress(TransferProgressState(true, fileName, index + 1, totalFiles, 0L, totalBytes, 0.0, null))

                DataOutputStream(BufferedOutputStream(conn.outputStream, 1024 * 1024)).use { out ->
                    out.writeBytes("--$boundary\r\n")
                    out.writeBytes("Content-Disposition: form-data; name=\"file\"; filename=\"$fileName\"\r\n")
                    out.writeBytes("Content-Type: application/octet-stream\r\n\r\n")
                    context.contentResolver.openInputStream(uri)?.use { input ->
                        while (true) {
                            if (cancel.get()) throw InterruptedException("Cancelled")
                            val n = input.read(buf)
                            if (n <= 0) break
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
            "mp3" -> "audio/mpeg"
            "flac" -> "audio/flac"
            "opus" -> "audio/opus"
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

    fun startDiscovery(
        context: Context,
        onUpdated: (List<DiscoveredHost>) -> Unit
    ): () -> Unit {
        val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager ?: return {}
        val found = LinkedHashMap<String, DiscoveredHost>()
        val listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {}
            override fun onServiceFound(service: NsdServiceInfo) {
                nsd.resolveService(service, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {}
                    override fun onServiceResolved(info: NsdServiceInfo) {
                        val hostAddr = info.host?.hostAddress ?: return
                        val plat = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
                            try {
                                info.attributes?.get("platform")?.decodeToString()?.lowercase().orEmpty()
                            } catch (_: Exception) {
                                ""
                            }
                        } else {
                            ""
                        }
                        synchronized(found) {
                            found[info.serviceName] = DiscoveredHost(info.serviceName, hostAddr, info.port, plat)
                            onUpdated(found.values.toList().sortedBy { it.name.lowercase() })
                        }
                    }
                })
            }
            override fun onServiceLost(service: NsdServiceInfo) {
                synchronized(found) {
                    found.remove(service.serviceName)
                    onUpdated(found.values.toList())
                }
            }
            override fun onDiscoveryStopped(serviceType: String) {}
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {}
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {}
        }
        try {
            nsd.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (_: Exception) {
        }
        return {
            try {
                nsd.stopServiceDiscovery(listener)
            } catch (_: Exception) {
            }
        }
    }
}
