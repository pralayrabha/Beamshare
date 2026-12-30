package app.beamshare.explorer

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import org.json.JSONArray
import org.json.JSONObject

/**
 * JNI bridge for PC Direct Transfer's temporary read-only WebDAV + HTML fallback server
 * inside `libandroid_server.so`.
 *
 * - Files selected via Android Storage Access Framework (`content://` URIs) are opened
 *   directly as detached kernel file descriptors (`ParcelFileDescriptor.detachFd()`) so
 *   Rust streams bytes straight to the TCP socket with bounded 1–4 MiB reusable buffers.
 * - SAF folders (`OpenDocumentTree`) are listed lazily per directory via `listTreeDirJson`.
 * - Filesystem-backed folders and Entire Storage (`/storage/emulated/0`) are read directly in Rust.
 */
object PcDirectBridge {
    @Volatile
    private var appContext: Context? = null

    init {
        System.loadLibrary("android_server")
    }

    fun initContext(context: Context) {
        appContext = context.applicationContext
    }

    /** Called by Rust via JNI on a background thread to obtain a read-only detached FD. */
    @JvmStatic
    fun openContentUriFd(uriStr: String): Int {
        val ctx = appContext ?: return -1
        return try {
            val uri = Uri.parse(uriStr)
            val pfd = ctx.contentResolver.openFileDescriptor(uri, "r") ?: return -1
            pfd.detachFd()
        } catch (_: Throwable) {
            -1
        }
    }

    /**
     * Called by Rust via JNI to lazily list one folder inside an Android SAF `OpenDocumentTree` URI.
     * Strictly rejects `..` or backslash segments and returns a JSON array of `DavEntry` objects.
     */
    @JvmStatic
    fun listTreeDirJson(treeUriStr: String, relPath: String): String {
        val ctx = appContext ?: return "[]"
        return try {
            val treeUri = Uri.parse(treeUriStr)
            val resolver = ctx.contentResolver
            var currentDocId = DocumentsContract.getTreeDocumentId(treeUri)

            val trimmed = relPath.trim('/')
            if (trimmed.isNotEmpty()) {
                val segments = trimmed.split('/')
                for (seg in segments) {
                    if (seg.isEmpty() || seg == "." || seg == ".." || seg.contains('\\')) {
                        return "[]"
                    }
                    val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, currentDocId)
                    var foundDocId: String? = null
                    resolver.query(
                        childrenUri,
                        arrayOf(
                            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                            DocumentsContract.Document.COLUMN_MIME_TYPE
                        ),
                        null,
                        null,
                        null
                    )?.use { c ->
                        val idIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
                        val nameIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                        val mimeIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
                        while (c.moveToNext()) {
                            val name = if (nameIdx >= 0 && !c.isNull(nameIdx)) c.getString(nameIdx).orEmpty() else ""
                            val mime = if (mimeIdx >= 0 && !c.isNull(mimeIdx)) c.getString(mimeIdx).orEmpty() else ""
                            if (name == seg && mime == DocumentsContract.Document.MIME_TYPE_DIR) {
                                foundDocId = if (idIdx >= 0 && !c.isNull(idIdx)) c.getString(idIdx) else null
                                break
                            }
                        }
                    }
                    currentDocId = foundDocId ?: return "[]"
                }
            }

            val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, currentDocId)
            val arr = JSONArray()
            resolver.query(
                childrenUri,
                arrayOf(
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                    DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                    DocumentsContract.Document.COLUMN_MIME_TYPE,
                    DocumentsContract.Document.COLUMN_SIZE,
                    DocumentsContract.Document.COLUMN_LAST_MODIFIED
                ),
                null,
                null,
                null
            )?.use { c ->
                val idIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_DOCUMENT_ID)
                val nameIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_DISPLAY_NAME)
                val mimeIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
                val sizeIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_SIZE)
                val modIdx = c.getColumnIndex(DocumentsContract.Document.COLUMN_LAST_MODIFIED)
                while (c.moveToNext()) {
                    val docId = if (idIdx >= 0 && !c.isNull(idIdx)) c.getString(idIdx).orEmpty() else continue
                    val name = if (nameIdx >= 0 && !c.isNull(nameIdx)) c.getString(nameIdx).orEmpty() else continue
                    if (name.isBlank() || name == "." || name == ".." || name.contains('/')) continue
                    val mime = if (mimeIdx >= 0 && !c.isNull(mimeIdx)) c.getString(mimeIdx).orEmpty() else ""
                    val isDir = mime == DocumentsContract.Document.MIME_TYPE_DIR
                    val size = if (!isDir && sizeIdx >= 0 && !c.isNull(sizeIdx)) c.getLong(sizeIdx).coerceAtLeast(0L) else 0L
                    val modMs = if (modIdx >= 0 && !c.isNull(modIdx)) c.getLong(modIdx).coerceAtLeast(0L) else 0L
                    val childUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, docId)
                    val childRel = if (trimmed.isEmpty()) name else "$trimmed/$name"
                    arr.put(
                        JSONObject()
                            .put("name", name)
                            .put("rel_path", childRel)
                            .put("is_dir", isDir)
                            .put("size", size)
                            .put("mime_type", if (isDir) "" else mime.ifBlank { "application/octet-stream" })
                            .put("modified_unix", modMs / 1000L)
                            .put("uri", childUri.toString())
                            .put("id", docId.hashCode().toUInt().toString(16))
                    )
                }
            }
            arr.toString()
        } catch (_: Throwable) {
            "[]"
        }
    }

    external fun startDirectServer(configJson: String): Int
    external fun getDirectStatusJson(): String
    external fun getDirectLastError(): String
    external fun drainDirectHistoryJson(): String
    external fun stopDirectServer()
}
