package app.beamshare.explorer

import android.content.Context
import android.net.Uri

/**
 * JNI bridge for PC Direct Transfer's temporary read-only WebDAV + HTML fallback server
 * inside `libandroid_server.so`.
 *
 * Files selected via Android Storage Access Framework (`content://` URIs) are opened
 * directly as detached kernel file descriptors (`ParcelFileDescriptor.detachFd()`) so
 * Rust streams bytes straight to the TCP socket with bounded 1–4 MiB reusable buffers
 * and zero JNI byte-array copying.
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

    external fun startDirectServer(configJson: String): Int
    external fun getDirectStatusJson(): String
    external fun getDirectLastError(): String
    external fun stopDirectServer()
}
