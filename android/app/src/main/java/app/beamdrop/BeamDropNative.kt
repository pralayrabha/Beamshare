package app.beamdrop

object BeamDropNative {
    init {
        System.loadLibrary("beamdrop_android")
    }

    external fun startServer(
        deviceName: String,
        downloadDir: String,
        httpPort: Int,
        peerPort: Int,
        requireApproval: Boolean,
    ): String

    external fun stopServer()

    external fun getStatus(): String

    external fun rotatePin(): String
}
