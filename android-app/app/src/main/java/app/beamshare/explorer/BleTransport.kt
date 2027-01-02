package app.beamshare.explorer

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.BluetoothLeAdvertiser
import android.bluetooth.le.BluetoothLeScanner
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import androidx.core.content.ContextCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

/**
 * Android BLE Discovery & Encrypted Credential Exchange adapter.
 *
 * SECURITY:
 * - BLE advertisements contain ONLY public UUID + short non-secret metadata
 *   (device name in scan response, hosting flag, public fingerprint prefix).
 * - Hotspot passwords and pairing tokens are NEVER placed in unencrypted advertisements.
 * - Credentials are exchanged strictly inside a GATT session using Rust's ephemeral
 *   X25519 + HKDF-SHA256 + ChaCha20-Poly1305 AEAD envelope.
 */
object BleTransport {
    val SERVICE_UUID: UUID = UUID.fromString("7f8b0001-5832-4a9c-b2e4-9d1a00000001")
    val CHAR_HANDSHAKE_UUID: UUID = UUID.fromString("7f8b0002-5832-4a9c-b2e4-9d1a00000001")
    val CHAR_CREDENTIAL_UUID: UUID = UUID.fromString("7f8b0003-5832-4a9c-b2e4-9d1a00000001")

    data class BlePeer(
        val address: String,
        val name: String,
        val platform: String,
        val rssi: Int,
        val hosting: Boolean
    )

    data class CredentialProvider(
        val ssid: String,
        val password: String,
        val hostIp: String,
        val port: Int,
        val networkChoice: String
    )

    private val mainHandler = Handler(Looper.getMainLooper())
    private val bleExecutor = Executors.newSingleThreadExecutor()
    private val preparedWrites = ConcurrentHashMap<String, ByteArrayOutputStream>()
    private var advertiser: BluetoothLeAdvertiser? = null
    private var advCallback: AdvertiseCallback? = null
    private var gattServer: BluetoothGattServer? = null
    private var scanner: BluetoothLeScanner? = null
    private var scanCallback: ScanCallback? = null
    @Volatile
    private var credentialProvider: (() -> CredentialProvider?)? = null
    @Volatile
    private var lastAckBytes: ByteArray = ByteArray(0)
    private val _advertiseError = MutableStateFlow<String?>(null)
    val advertiseError: StateFlow<String?> = _advertiseError.asStateFlow()
    private val _advertisingActive = MutableStateFlow(false)
    val advertisingActive: StateFlow<Boolean> = _advertisingActive.asStateFlow()
    private val _scanError = MutableStateFlow<String?>(null)
    val scanError: StateFlow<String?> = _scanError.asStateFlow()
    private val _scanningActive = MutableStateFlow(false)
    val scanningActive: StateFlow<Boolean> = _scanningActive.asStateFlow()
    val lastAdvertiseError: String?
        get() = _advertiseError.value

    fun requiredPermissions(): Array<String> {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            arrayOf(
                Manifest.permission.BLUETOOTH_SCAN,
                Manifest.permission.BLUETOOTH_ADVERTISE,
                Manifest.permission.BLUETOOTH_CONNECT
            )
        } else {
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }
    }

    fun hasPermissions(context: Context): Boolean {
        return requiredPermissions().all {
            ContextCompat.checkSelfPermission(context, it) == PackageManager.PERMISSION_GRANTED
        }
    }

    fun isAvailable(context: Context): Boolean {
        return try {
            val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
            val adapter = mgr?.adapter ?: return false
            adapter.isEnabled && adapter.bluetoothLeAdvertiser != null
        } catch (_: Throwable) {
            false
        }
    }

    fun isAdvertising(): Boolean = gattServer != null && advertiser != null

    fun updateCredentialProvider(provider: () -> CredentialProvider?) {
        credentialProvider = provider
    }

    private const val BLE_PAGE_SIZE = 180
    @Volatile
    private var ackPageIndex: Int = 0

    private fun buildCurrentAckPage(): ByteArray {
        val full = lastAckBytes
        if (full.isEmpty()) return ByteArray(0)
        val totalPages = ((full.size + BLE_PAGE_SIZE - 1) / BLE_PAGE_SIZE).coerceAtLeast(1)
        val idx = ackPageIndex.coerceIn(0, totalPages - 1)
        val start = idx * BLE_PAGE_SIZE
        val end = (start + BLE_PAGE_SIZE).coerceAtMost(full.size)
        val header = "$idx/$totalPages|".toByteArray(Charsets.UTF_8)
        val out = ByteArray(header.size + (end - start))
        System.arraycopy(header, 0, out, 0, header.size)
        System.arraycopy(full, start, out, header.size, end - start)
        return out
    }

    @SuppressLint("MissingPermission")
    private fun processHandshakePayload(
        device: BluetoothDevice?,
        requestId: Int,
        payload: ByteArray,
        responseNeeded: Boolean
    ) {
        val text = String(payload, Charsets.UTF_8).trim()
        // Fast path: client asking for the next <=180-byte page of the sealed HandshakeAck.
        if (text.startsWith("P:")) {
            val idx = text.removePrefix("P:").toIntOrNull() ?: 0
            ackPageIndex = idx.coerceAtLeast(0)
            if (responseNeeded) {
                try {
                    gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null)
                } catch (_: Throwable) {
                }
            }
            return
        }
        // Dispatch off the Bluetooth Binder thread because starting Wi-Fi Direct on demand
        // can take several seconds; blocking the Binder thread stalls other GATT callbacks.
        bleExecutor.execute {
            val creds = try {
                credentialProvider?.invoke()
            } catch (_: Throwable) {
                null
            }
            val ackJson = if (creds != null) {
                try {
                    RustServerBridge.acceptHandshakeAndSealWifiJson(
                        text,
                        creds.ssid,
                        creds.password,
                        creds.hostIp,
                        creds.port,
                        creds.networkChoice
                    )
                } catch (_: Throwable) {
                    ""
                }
            } else {
                ""
            }
            lastAckBytes = ackJson.toByteArray(Charsets.UTF_8)
            ackPageIndex = 0
            if (responseNeeded) {
                try {
                    val status = if (ackJson.isNotBlank()) BluetoothGatt.GATT_SUCCESS else BluetoothGatt.GATT_FAILURE
                    gattServer?.sendResponse(device, requestId, status, 0, null)
                } catch (_: Throwable) {
                }
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun launchAdvertising(
        adv: BluetoothLeAdvertiser,
        includeNameInScanResp: Boolean,
        tagBytes: ByteArray
    ) {
        // Primary packet carries ONLY the 128-bit UUID (21 bytes <= 31-byte legacy BLE limit).
        // Putting device name in the primary packet caused ADVERTISE_FAILED_DATA_TOO_LARGE
        // on almost every Android phone whose Bluetooth name is longer than 8 characters.
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .addServiceUuid(ParcelUuid(SERVICE_UUID))
            .build()
        val scanResp = if (includeNameInScanResp) {
            AdvertiseData.Builder()
                .setIncludeDeviceName(true)
                .build()
        } else {
            AdvertiseData.Builder()
                .addServiceData(ParcelUuid(SERVICE_UUID), tagBytes)
                .build()
        }
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
            .setConnectable(true)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_HIGH)
            .build()
        val cb = object : AdvertiseCallback() {
            override fun onStartSuccess(settingsInEffect: AdvertiseSettings?) {
                _advertiseError.value = null
                _advertisingActive.value = true
            }

            override fun onStartFailure(errorCode: Int) {
                if (includeNameInScanResp && errorCode == ADVERTISE_FAILED_DATA_TOO_LARGE) {
                    try {
                        launchAdvertising(adv, includeNameInScanResp = false, tagBytes = tagBytes)
                    } catch (e: Throwable) {
                        _advertisingActive.value = false
                        _advertiseError.value = "BLE advertise retry failed: ${e.message}"
                    }
                    return
                }
                if (errorCode == ADVERTISE_FAILED_ALREADY_STARTED) {
                    _advertiseError.value = null
                    _advertisingActive.value = true
                    return
                }
                _advertisingActive.value = false
                _advertiseError.value = when (errorCode) {
                    ADVERTISE_FAILED_DATA_TOO_LARGE -> "BLE packet too large."
                    ADVERTISE_FAILED_TOO_MANY_ADVERTISERS -> "Too many BLE advertisers active."
                    ADVERTISE_FAILED_FEATURE_UNSUPPORTED -> "This phone does not support BLE advertising."
                    else -> "BLE advertising failed (code $errorCode)."
                }
            }
        }
        advCallback = cb
        advertiser = adv
        adv.startAdvertising(settings, data, scanResp, cb)
    }

    @SuppressLint("MissingPermission")
    fun startHostAdvertising(
        context: Context,
        hosting: Boolean,
        hotspotCapable: Boolean,
        provider: () -> CredentialProvider?
    ): Boolean {
        if (!hasPermissions(context)) {
            _advertisingActive.value = false
            _advertiseError.value = "Bluetooth permissions not granted."
            return false
        }
        val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager ?: return false
        val adapter: BluetoothAdapter = mgr.adapter ?: return false
        if (!adapter.isEnabled) {
            _advertisingActive.value = false
            _advertiseError.value = "Bluetooth is turned OFF."
            return false
        }

        if (isAdvertising()) {
            credentialProvider = provider
            _advertiseError.value = null
            _advertisingActive.value = true
            return true
        }
        stopHostAdvertising()
        credentialProvider = provider
        _advertiseError.value = null

        return try {
            val adv = adapter.bluetoothLeAdvertiser ?: run {
                _advertisingActive.value = false
                _advertiseError.value = "This phone does not support BLE advertising."
                stopHostAdvertising()
                return false
            }
            // Strictly non-secret metadata only — NO Wi-Fi password or pairing token in advertisements!
            val safeMeta = try {
                RustServerBridge.createBleAdvertisementJson(hosting, hotspotCapable)
            } catch (_: Throwable) {
                "{}"
            }
            val tagBytes = try {
                JSONObject(safeMeta).optString("session_tag", "xshare").take(8).toByteArray(Charsets.UTF_8)
            } catch (_: Throwable) {
                "xshare".toByteArray(Charsets.UTF_8)
            }

            val advStarted = java.util.concurrent.atomic.AtomicBoolean(false)
            lateinit var serverRef: BluetoothGattServer
            val server = mgr.openGattServer(context.applicationContext, object : BluetoothGattServerCallback() {
                override fun onServiceAdded(status: Int, service: BluetoothGattService?) {
                    if (service?.uuid != SERVICE_UUID) return
                    if (status == BluetoothGatt.GATT_SUCCESS) {
                        if (advStarted.compareAndSet(false, true)) {
                            mainHandler.post {
                                if (gattServer === serverRef) {
                                    try {
                                        launchAdvertising(adv, includeNameInScanResp = true, tagBytes = tagBytes)
                                    } catch (e: Throwable) {
                                        _advertisingActive.value = false
                                        _advertiseError.value = "BLE advertise failed: ${e.message}"
                                    }
                                }
                            }
                        }
                    } else {
                        _advertisingActive.value = false
                        _advertiseError.value = "BLE GATT service failed to register (status $status)."
                    }
                }

                override fun onCharacteristicWriteRequest(
                    device: BluetoothDevice?,
                    requestId: Int,
                    characteristic: BluetoothGattCharacteristic?,
                    preparedWrite: Boolean,
                    responseNeeded: Boolean,
                    offset: Int,
                    value: ByteArray?
                ) {
                    if (characteristic?.uuid == CHAR_HANDSHAKE_UUID && value != null) {
                        if (preparedWrite) {
                            val key = device?.address ?: "peer"
                            val buf = preparedWrites.getOrPut(key) { ByteArrayOutputStream() }
                            if (offset == 0) buf.reset()
                            buf.write(value)
                            if (responseNeeded) {
                                gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, offset, value)
                            }
                            return
                        }
                        if (value.isNotEmpty()) {
                            processHandshakePayload(device, requestId, value, responseNeeded)
                            return
                        }
                    }
                    if (responseNeeded) {
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_FAILURE, 0, null)
                    }
                }

                override fun onExecuteWrite(device: BluetoothDevice?, requestId: Int, execute: Boolean) {
                    val key = device?.address ?: "peer"
                    val buf = preparedWrites.remove(key)
                    if (!execute || buf == null || buf.size() == 0) {
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null)
                        return
                    }
                    processHandshakePayload(device, requestId, buf.toByteArray(), responseNeeded = true)
                }

                override fun onCharacteristicReadRequest(
                    device: BluetoothDevice?,
                    requestId: Int,
                    offset: Int,
                    characteristic: BluetoothGattCharacteristic?
                ) {
                    if (characteristic?.uuid == CHAR_CREDENTIAL_UUID) {
                        val page = buildCurrentAckPage()
                        val slice = if (offset >= page.size) ByteArray(0) else page.copyOfRange(offset, page.size)
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, offset, slice)
                    } else {
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_FAILURE, 0, null)
                    }
                }
            }) ?: return false
            serverRef = server

            val svc = BluetoothGattService(SERVICE_UUID, BluetoothGattService.SERVICE_TYPE_PRIMARY)
            val handshakeChar = BluetoothGattCharacteristic(
                CHAR_HANDSHAKE_UUID,
                BluetoothGattCharacteristic.PROPERTY_WRITE,
                BluetoothGattCharacteristic.PERMISSION_WRITE
            )
            val credChar = BluetoothGattCharacteristic(
                CHAR_CREDENTIAL_UUID,
                BluetoothGattCharacteristic.PROPERTY_READ,
                BluetoothGattCharacteristic.PERMISSION_READ
            )
            svc.addCharacteristic(handshakeChar)
            svc.addCharacteristic(credChar)
            gattServer = server
            val added = server.addService(svc)
            if (!added) {
                stopHostAdvertising()
                _advertiseError.value = "Could not add X-Share BLE GATT service."
                return false
            }
            // Safety fallback for OEM ROMs that occasionally skip onServiceAdded callback
            mainHandler.postDelayed({
                if (gattServer === serverRef && advStarted.compareAndSet(false, true)) {
                    try {
                        launchAdvertising(adv, includeNameInScanResp = true, tagBytes = tagBytes)
                    } catch (e: Throwable) {
                        _advertisingActive.value = false
                        _advertiseError.value = "BLE advertise failed: ${e.message}"
                    }
                }
            }, 900L)
            true
        } catch (e: Throwable) {
            stopHostAdvertising()
            _advertiseError.value = "BLE start failed: ${e.message}"
            false
        }
    }

    @SuppressLint("MissingPermission")
    fun stopHostAdvertising() {
        credentialProvider = null
        lastAckBytes = ByteArray(0)
        ackPageIndex = 0
        preparedWrites.clear()
        _advertisingActive.value = false
        try {
            advCallback?.let { advertiser?.stopAdvertising(it) }
        } catch (_: Throwable) {
        }
        advCallback = null
        advertiser = null
        try {
            gattServer?.close()
        } catch (_: Throwable) {
        }
        gattServer = null
    }

    @SuppressLint("MissingPermission")
    fun startScanning(
        context: Context,
        onPeersUpdated: (List<BlePeer>) -> Unit
    ): () -> Unit {
        if (!hasPermissions(context)) {
            _scanningActive.value = false
            _scanError.value = "Bluetooth permissions not granted."
            return {}
        }
        val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager ?: return {}
        val adapter = mgr.adapter ?: return {}
        if (!adapter.isEnabled) {
            _scanningActive.value = false
            _scanError.value = "Bluetooth is turned OFF."
            return {}
        }
        val leScanner = adapter.bluetoothLeScanner ?: run {
            _scanningActive.value = false
            _scanError.value = "BLE scanner unavailable."
            return {}
        }

        val peers = LinkedHashMap<String, BlePeer>()
        val lastSeenMs = HashMap<String, Long>()
        var stopped = false

        fun publishLocked(nowMs: Long) {
            val staleIter = lastSeenMs.entries.iterator()
            while (staleIter.hasNext()) {
                val e = staleIter.next()
                if (nowMs - e.value > 18_000L) {
                    staleIter.remove()
                    peers.remove(e.key)
                }
            }
            val snap = peers.values.toList()
            mainHandler.post {
                if (!stopped) {
                    onPeersUpdated(snap)
                }
            }
        }

        fun recordResult(result: ScanResult) {
            val dev = result.device ?: return
            val addr = dev.address ?: return
            val rawName = try {
                dev.name?.takeIf { it.isNotBlank() } ?: result.scanRecord?.deviceName?.takeIf { it.isNotBlank() }
            } catch (_: SecurityException) {
                null
            }
            val nowMs = System.currentTimeMillis()
            synchronized(peers) {
                val prev = peers[addr]
                val resolvedName = rawName ?: prev?.name?.takeIf { it != "X-Share Device" } ?: "X-Share Device"
                peers[addr] = BlePeer(
                    address = addr,
                    name = resolvedName,
                    platform = "unknown",
                    rssi = result.rssi,
                    hosting = true
                )
                lastSeenMs[addr] = nowMs
                publishLocked(nowMs)
            }
        }

        val cb = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                recordResult(result)
            }

            override fun onBatchScanResults(results: MutableList<ScanResult>) {
                results.forEach { recordResult(it) }
            }

            override fun onScanFailed(errorCode: Int) {
                if (errorCode == SCAN_FAILED_ALREADY_STARTED) {
                    _scanError.value = null
                    _scanningActive.value = true
                    return
                }
                _scanningActive.value = false
                _scanError.value = when (errorCode) {
                    SCAN_FAILED_APPLICATION_REGISTRATION_FAILED -> "BLE scan registration failed — toggle Bluetooth."
                    SCAN_FAILED_FEATURE_UNSUPPORTED -> "BLE scanning unsupported on this device."
                    SCAN_FAILED_INTERNAL_ERROR -> "BLE scanner internal error."
                    else -> "BLE scan failed (code $errorCode)."
                }
            }
        }
        val filters = listOf(ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE_UUID)).build())
        val settings = ScanSettings.Builder()
            .setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY)
            .build()
        return try {
            _scanError.value = null
            _scanningActive.value = true
            scanCallback = cb
            scanner = leScanner
            leScanner.startScan(filters, settings, cb)
            val stopFn: () -> Unit = {
                stopped = true
                try {
                    leScanner.stopScan(cb)
                } catch (_: Throwable) {
                }
                if (scanCallback === cb) {
                    scanCallback = null
                    _scanningActive.value = false
                }
            }
            stopFn
        } catch (e: Throwable) {
            _scanningActive.value = false
            _scanError.value = "BLE scan start failed: ${e.message}"
            {}
        }
    }

    /**
     * Connects to a BLE peer's GATT server, executes X25519 handshake via Rust JNI,
     * and decrypts the AEAD-sealed Wi-Fi credentials payload.
     */
    @SuppressLint("MissingPermission")
    fun requestEncryptedWifiCredentials(
        context: Context,
        deviceAddress: String,
        clientName: String,
        preferAp: Boolean = false,
        onCredentials: (JSONObject) -> Unit,
        onError: (String) -> Unit
    ) {
        if (!hasPermissions(context)) {
            onError("Bluetooth permissions not granted.")
            return
        }
        val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        val adapter = mgr?.adapter
        if (adapter == null || !adapter.isEnabled) {
            onError("Bluetooth is turned off.")
            return
        }
        val device = try {
            adapter.getRemoteDevice(deviceAddress)
        } catch (e: Throwable) {
            onError("Invalid BLE device address: ${e.message}")
            return
        }
        val baseInitJson = try {
            RustServerBridge.createHandshakeInitJson(clientName, "android")
        } catch (e: Throwable) {
            onError("Crypto handshake init failed: ${e.message}")
            return
        }
        if (baseInitJson.isBlank()) {
            onError("Could not create ephemeral X25519 handshake.")
            return
        }
        val initJson = if (preferAp) {
            try {
                JSONObject(baseInitJson).apply { put("prefer_ap", true) }.toString()
            } catch (_: Throwable) {
                baseInitJson
            }
        } else {
            baseInitJson
        }
        val assembledAck = StringBuilder()
        var pendingPageWrite = false
        var retriedDiscovery = false
        val gattCallback = object : BluetoothGattCallback() {
            private fun finishWithAck(gatt: BluetoothGatt, fullAck: String) {
                try {
                    gatt.close()
                } catch (_: Throwable) {
                }
                if (fullAck.isBlank()) {
                    onError("Could not read encrypted session credentials over BLE.")
                    return
                }
                val decrypted = try {
                    RustServerBridge.openHandshakeAckAndCredentialsJson(fullAck)
                } catch (_: Throwable) {
                    ""
                }
                if (decrypted.isBlank()) {
                    onError("Failed to authenticate/decrypt BLE credentials.")
                    return
                }
                try {
                    onCredentials(JSONObject(decrypted))
                } catch (e: Throwable) {
                    onError("Invalid credentials payload: ${e.message}")
                }
            }

            private fun handleCredentialRead(gatt: BluetoothGatt, rawBytes: ByteArray, status: Int) {
                val raw = String(rawBytes, Charsets.UTF_8)
                if (status != BluetoothGatt.GATT_SUCCESS || raw.isBlank()) {
                    try {
                        gatt.close()
                    } catch (_: Throwable) {
                    }
                    onError("Could not read encrypted session credentials over BLE.")
                    return
                }
                val pipe = raw.indexOf('|')
                val slash = if (pipe > 0) raw.indexOf('/') else -1
                if (pipe > 0 && slash in 1 until pipe) {
                    val idx = raw.substring(0, slash).toIntOrNull()
                    val total = raw.substring(slash + 1, pipe).toIntOrNull()
                    val body = raw.substring(pipe + 1)
                    if (idx != null && total != null && total in 1..64) {
                        if (idx == 0) assembledAck.clear()
                        assembledAck.append(body)
                        if (idx + 1 < total) {
                            val hs = gatt.getService(SERVICE_UUID)?.getCharacteristic(CHAR_HANDSHAKE_UUID)
                            if (hs == null) {
                                try {
                                    gatt.close()
                                } catch (_: Throwable) {
                                }
                                onError("BLE handshake characteristic lost during transfer.")
                                return
                            }
                            pendingPageWrite = true
                            val nextCmd = "P:${idx + 1}".toByteArray(Charsets.UTF_8)
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                gatt.writeCharacteristic(hs, nextCmd, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT)
                            } else {
                                @Suppress("DEPRECATION")
                                hs.value = nextCmd
                                @Suppress("DEPRECATION")
                                gatt.writeCharacteristic(hs)
                            }
                            return
                        }
                        finishWithAck(gatt, assembledAck.toString().trim())
                        return
                    }
                }
                finishWithAck(gatt, raw.trim())
            }

            override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
                if (newState == BluetoothProfile.STATE_CONNECTED) {
                    if (!gatt.requestMtu(512)) {
                        gatt.discoverServices()
                    }
                } else if (newState == BluetoothProfile.STATE_DISCONNECTED && status != BluetoothGatt.GATT_SUCCESS) {
                    gatt.close()
                    onError("BLE connection closed (status $status).")
                }
            }

            override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
                gatt.discoverServices()
            }

            override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
                val svc = gatt.getService(SERVICE_UUID)
                val hs = svc?.getCharacteristic(CHAR_HANDSHAKE_UUID)
                if (svc == null || hs == null) {
                    if (!retriedDiscovery) {
                        retriedDiscovery = true
                        try {
                            gatt.javaClass.getMethod("refresh").invoke(gatt)
                        } catch (_: Throwable) {
                        }
                        mainHandler.postDelayed({
                            try {
                                gatt.discoverServices()
                            } catch (_: Throwable) {
                                try { gatt.close() } catch (_: Throwable) {}
                                onError("Peer does not expose X-Share BLE handshake service.")
                            }
                        }, 350L)
                        return
                    }
                    gatt.close()
                    onError("Peer does not expose X-Share BLE handshake service.")
                    return
                }
                pendingPageWrite = false
                val bytes = initJson.toByteArray(Charsets.UTF_8)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    gatt.writeCharacteristic(hs, bytes, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT)
                } else {
                    @Suppress("DEPRECATION")
                    hs.value = bytes
                    @Suppress("DEPRECATION")
                    gatt.writeCharacteristic(hs)
                }
            }

            override fun onCharacteristicWrite(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                status: Int
            ) {
                val cred = gatt.getService(SERVICE_UUID)?.getCharacteristic(CHAR_CREDENTIAL_UUID)
                if (status != BluetoothGatt.GATT_SUCCESS || cred == null) {
                    gatt.close()
                    onError(if (pendingPageWrite) "BLE page request failed." else "Peer rejected BLE handshake.")
                    return
                }
                gatt.readCharacteristic(cred)
            }

            override fun onCharacteristicRead(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                value: ByteArray,
                status: Int
            ) {
                handleCredentialRead(gatt, value, status)
            }

            @Deprecated("Deprecated in API 33")
            override fun onCharacteristicRead(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                status: Int
            ) {
                @Suppress("DEPRECATION")
                handleCredentialRead(gatt, characteristic.value ?: ByteArray(0), status)
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            device.connectGatt(context.applicationContext, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
        } else {
            device.connectGatt(context.applicationContext, false, gattCallback)
        }
    }
}
