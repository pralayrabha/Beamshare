package app.beamshare.explorer

/**
 * JNI bridge loading `libandroid_server.so` compiled from `crates/android_server` via `cargo-ndk`.
 */
object RustServerBridge {
    init {
        System.loadLibrary("android_server")
    }

    external fun startServer(rootPath: String, pin: String, port: Int): Boolean
    external fun isClientConnected(): Boolean
    external fun getCurrentPin(): String
    external fun drainHistoryJson(): String
    external fun stopServer()
}
