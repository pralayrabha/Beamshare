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
    external fun getTlsFingerprint(): String
    external fun getSessionId(): String
    external fun createBleAdvertisementJson(hosting: Boolean, hotspotCapable: Boolean): String
    external fun createHandshakeInitJson(clientName: String, platform: String): String
    external fun acceptHandshakeAndSealWifiJson(
        initJson: String,
        ssid: String,
        password: String,
        hostIp: String,
        port: Int,
        networkChoice: String
    ): String
    external fun openHandshakeAckAndCredentialsJson(ackJson: String): String
    external fun drainHistoryJson(): String
    external fun stopServer()
}
