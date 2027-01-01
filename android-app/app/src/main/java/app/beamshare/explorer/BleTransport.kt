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
import android.os.ParcelUuid
import androidx.core.content.ContextCompat
import org.json.JSONObject
import java.util.UUID

/**
 * Android BLE Discovery & Encrypted Credential Exchange adapter.
 *
 * SECURITY:
 * - BLE advertisements contain ONLY public UUID + short non-secret metadata
 *   (device name, platform, hosting flag, public fingerprint prefix).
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

    private var advertiser: BluetoothLeAdvertiser? = null
    private var advCallback: AdvertiseCallback? = null
    private var gattServer: BluetoothGattServer? = null
    private var scanner: BluetoothLeScanner? = null
    private var scanCallback: ScanCallback? = null
    @Volatile
    private var credentialProvider: (() -> CredentialProvider?)? = null
    @Volatile
    private var lastAckBytes: ByteArray = ByteArray(0)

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

    @SuppressLint("MissingPermission")
    fun startHostAdvertising(
        context: Context,
        hosting: Boolean,
        hotspotCapable: Boolean,
        provider: () -> CredentialProvider?
    ): Boolean {
        if (!hasPermissions(context)) return false
        val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager ?: return false
        val adapter: BluetoothAdapter = mgr.adapter ?: return false
        if (!adapter.isEnabled) return false

        if (isAdvertising()) {
            credentialProvider = provider
            return true
        }
        stopHostAdvertising()
        credentialProvider = provider

        return try {
            val server = mgr.openGattServer(context.applicationContext, object : BluetoothGattServerCallback() {
                override fun onCharacteristicWriteRequest(
                    device: BluetoothDevice?,
                    requestId: Int,
                    characteristic: BluetoothGattCharacteristic?,
                    preparedWrite: Boolean,
                    responseNeeded: Boolean,
                    offset: Int,
                    value: ByteArray?
                ) {
                    if (characteristic?.uuid == CHAR_HANDSHAKE_UUID && value != null && value.isNotEmpty()) {
                        val initJson = String(value, Charsets.UTF_8)
                        val creds = credentialProvider?.invoke()
                        val ackJson = if (creds != null) {
                            try {
                                RustServerBridge.acceptHandshakeAndSealWifiJson(
                                    initJson,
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
                        if (responseNeeded) {
                            gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null)
                        }
                    } else if (responseNeeded) {
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_FAILURE, 0, null)
                    }
                }

                override fun onCharacteristicReadRequest(
                    device: BluetoothDevice?,
                    requestId: Int,
                    offset: Int,
                    characteristic: BluetoothGattCharacteristic?
                ) {
                    if (characteristic?.uuid == CHAR_CREDENTIAL_UUID) {
                        val data = lastAckBytes
                        val slice = if (offset >= data.size) ByteArray(0) else data.copyOfRange(offset, data.size)
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, offset, slice)
                    } else {
                        gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_FAILURE, 0, null)
                    }
                }
            }) ?: return false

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
            server.addService(svc)
            gattServer = server

            val adv = adapter.bluetoothLeAdvertiser ?: return false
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
            val data = AdvertiseData.Builder()
                .setIncludeDeviceName(true)
                .addServiceUuid(ParcelUuid(SERVICE_UUID))
                .build()
            val scanResp = AdvertiseData.Builder()
                .addServiceData(ParcelUuid(SERVICE_UUID), tagBytes)
                .build()
            val settings = AdvertiseSettings.Builder()
                .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
                .setConnectable(true)
                .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
                .build()
            val cb = object : AdvertiseCallback() {}
            advCallback = cb
            advertiser = adv
            adv.startAdvertising(settings, data, scanResp, cb)
            true
        } catch (_: Throwable) {
            stopHostAdvertising()
            false
        }
    }

    @SuppressLint("MissingPermission")
    fun stopHostAdvertising() {
        credentialProvider = null
        lastAckBytes = ByteArray(0)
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
        if (!hasPermissions(context)) return {}
        val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager ?: return {}
        val adapter = mgr.adapter ?: return {}
        if (!adapter.isEnabled) return {}
        val leScanner = adapter.bluetoothLeScanner ?: return {}

        val peers = LinkedHashMap<String, BlePeer>()
        val cb = object : ScanCallback() {
            override fun onScanResult(callbackType: Int, result: ScanResult) {
                val dev = result.device ?: return
                val addr = dev.address ?: return
                val name = try {
                    dev.name?.takeIf { it.isNotBlank() } ?: result.scanRecord?.deviceName?.takeIf { it.isNotBlank() }
                } catch (_: SecurityException) {
                    null
                } ?: "X-Share Device"
                synchronized(peers) {
                    peers[addr] = BlePeer(
                        address = addr,
                        name = name,
                        platform = "unknown",
                        rssi = result.rssi,
                        hosting = true
                    )
                    onPeersUpdated(peers.values.toList())
                }
            }
        }
        val filters = listOf(ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE_UUID)).build())
        val settings = ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build()
        return try {
            scanCallback = cb
            scanner = leScanner
            leScanner.startScan(filters, settings, cb)
            val stopFn: () -> Unit = {
                try {
                    leScanner.stopScan(cb)
                } catch (_: Throwable) {
                }
            }
            stopFn
        } catch (_: Throwable) {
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
        val initJson = try {
            RustServerBridge.createHandshakeInitJson(clientName, "android")
        } catch (e: Throwable) {
            onError("Crypto handshake init failed: ${e.message}")
            return
        }
        if (initJson.isBlank()) {
            onError("Could not create ephemeral X25519 handshake.")
            return
        }
        device.connectGatt(context.applicationContext, false, object : BluetoothGattCallback() {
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
                    gatt.close()
                    onError("Peer does not expose X-Share BLE handshake service.")
                    return
                }
                hs.value = initJson.toByteArray(Charsets.UTF_8)
                gatt.writeCharacteristic(hs)
            }

            override fun onCharacteristicWrite(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                status: Int
            ) {
                val cred = gatt.getService(SERVICE_UUID)?.getCharacteristic(CHAR_CREDENTIAL_UUID)
                if (status != BluetoothGatt.GATT_SUCCESS || cred == null) {
                    gatt.close()
                    onError("Peer rejected BLE handshake.")
                    return
                }
                gatt.readCharacteristic(cred)
            }

            override fun onCharacteristicRead(
                gatt: BluetoothGatt,
                characteristic: BluetoothGattCharacteristic,
                status: Int
            ) {
                val raw = characteristic.value?.let { String(it, Charsets.UTF_8) }.orEmpty()
                gatt.close()
                if (status != BluetoothGatt.GATT_SUCCESS || raw.isBlank()) {
                    onError("Could not read encrypted session credentials over BLE.")
                    return
                }
                val decrypted = try {
                    RustServerBridge.openHandshakeAckAndCredentialsJson(raw)
                } catch (e: Throwable) {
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
        })
    }
}
