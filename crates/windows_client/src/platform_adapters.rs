//! Platform-specific connection adapters for Windows (and safe stubs for Linux/other OS):
//! - **Native Windows Wi-Fi API (`wlanapi.dll`)**: automatically connects Windows to an Android
//!   Local-Only Hotspot using encrypted credentials received over the X25519 handshake, and
//!   removes the temporary WLAN profile when the session ends.
//! - **Windows BLE Adapter**: detects Bluetooth LE availability and scans nearby X-Share
//!   advertisements (which carry zero Wi-Fi passwords) via WinRT without popping a console window.
//! - **Windows → Windows Connection Manager**: selects network transport in priority order:
//!   1. Existing shared local Wi-Fi
//!   2. Wi-Fi Direct (if supported by the adapter driver)
//!   3. Windows Mobile Hotspot (only with explicit user permission)

use shared::NetworkChoice;

/// Snapshot of local platform wireless capabilities.
#[derive(Debug, Clone, Default)]
pub struct PlatformWirelessCaps {
    #[allow(dead_code)]
    pub platform: &'static str,
    #[allow(dead_code)]
    pub wifi_auto_connect: bool,
    pub wifi_direct_supported: bool,
    pub windows_hotspot_supported: bool,
    pub ble_available: bool,
}

#[derive(Debug, Clone)]
pub struct BleDiscoveredPeer {
    pub name: String,
    #[allow(dead_code)]
    pub address: String,
    pub rssi: i32,
}

/// Evaluates network selection priority for Scenario D (Windows → Windows).
pub fn choose_windows_to_windows_network(
    same_local_wifi: bool,
    caps: &PlatformWirelessCaps,
    user_approved_hotspot: bool,
) -> (NetworkChoice, &'static str) {
    if same_local_wifi {
        return (
            NetworkChoice::ExistingWifi,
            "Both PCs share a local Wi-Fi network — direct TLS link selected.",
        );
    }
    if caps.wifi_direct_supported {
        return (
            NetworkChoice::WifiDirect,
            "No shared Wi-Fi — Wi-Fi Direct is supported and selected next.",
        );
    }
    if caps.windows_hotspot_supported && user_approved_hotspot {
        return (
            NetworkChoice::WindowsMobileHotspot,
            "Windows Mobile Hotspot approved by user.",
        );
    }
    (
        NetworkChoice::ExistingWifi,
        "Connect both PCs to the same Wi-Fi, or approve Windows Mobile Hotspot.",
    )
}

/// Probes wireless & BLE capabilities without spawning any terminal window.
pub fn probe_capabilities() -> PlatformWirelessCaps {
    #[cfg(target_os = "windows")]
    {
        windows_impl::probe_capabilities()
    }
    #[cfg(not(target_os = "windows"))]
    {
        PlatformWirelessCaps {
            platform: std::env::consts::OS,
            wifi_auto_connect: false,
            wifi_direct_supported: false,
            windows_hotspot_supported: false,
            ble_available: false,
        }
    }
}

/// Connects Windows to an Android Local-Only Hotspot via native `wlanapi.dll` (`WlanSetProfile` + `WlanConnect`).
#[allow(dead_code)]
pub fn connect_to_hotspot_wifi(ssid: &str, password: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::connect_to_wifi(ssid, password)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (ssid, password);
        Err("Automatic Wi-Fi profile connection via wlanapi.dll is available on Windows.".into())
    }
}

/// Deletes the temporary hotspot WLAN profile on disconnect/stop.
pub fn remove_temp_hotspot_profile(ssid: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = windows_impl::delete_wifi_profile(ssid);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = ssid;
    }
}

/// Best-effort BLE advertisement scan for X-Share devices (zero passwords in advertisements).
pub fn scan_ble_peers(timeout_secs: u64) -> Vec<BleDiscoveredPeer> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::scan_ble(timeout_secs)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = timeout_secs;
        Vec::new()
    }
}

/// Executes X-Share's encrypted X25519 + ChaCha20-Poly1305 handshake over BLE GATT on Windows
/// (returns the peer's raw `HandshakeAck` JSON containing sealed Wi-Fi Direct / hotspot credentials).
pub fn ble_exchange_encrypted_credentials(ble_address: &str, init_json: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::ble_exchange_credentials(ble_address, init_json)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (ble_address, init_json);
        Err("BLE GATT auto-join is available on Windows 10/11.".into())
    }
}

/// Minimal standard Base64 encoder used to safely pass JSON payloads to WinRT without shell escaping issues.
pub fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Builds a WPA2-PSK (or open) Windows WLAN XML profile for `WlanSetProfile`.
#[allow(dead_code)]
pub fn build_wlan_profile_xml(ssid: &str, password: &str) -> String {
    let escaped_ssid = xml_escape(ssid);
    let escaped_pass = xml_escape(password);
    if password.is_empty() {
        format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{escaped_ssid}</name>
  <SSIDConfig><SSID><name>{escaped_ssid}</name></SSID></SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>manual</connectionMode>
  <MSM><security><authEncryption>
    <authentication>open</authentication>
    <encryption>none</encryption>
    <useOneX>false</useOneX>
  </authEncryption></security></MSM>
</WLANProfile>"#
        )
    } else {
        format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{escaped_ssid}</name>
  <SSIDConfig><SSID><name>{escaped_ssid}</name></SSID></SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>manual</connectionMode>
  <MSM><security>
    <authEncryption>
      <authentication>WPA2PSK</authentication>
      <encryption>AES</encryption>
      <useOneX>false</useOneX>
    </authEncryption>
    <sharedKey>
      <keyType>passPhrase</keyType>
      <protected>false</protected>
      <keyMaterial>{escaped_pass}</keyMaterial>
    </sharedKey>
  </security></MSM>
</WLANProfile>"#
        )
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const WLAN_PROFILE_USER: u32 = 2;
    const WLAN_CONNECTION_MODE_PROFILE: u32 = 0;
    const DOT11_BSS_TYPE_INFRASTRUCTURE: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct WlanInterfaceInfo {
        interface_guid: Guid,
        str_interface_description: [u16; 256],
        is_state: u32,
    }

    #[repr(C)]
    struct WlanInterfaceInfoList {
        dw_number_of_items: u32,
        dw_index: u32,
        interface_info: [WlanInterfaceInfo; 1],
    }

    #[repr(C)]
    struct WlanConnectionParameters {
        wlan_connection_mode: u32,
        str_profile: *const u16,
        p_dot11_ssid: *const c_void,
        p_desired_bssid_list: *const c_void,
        dot11_bss_type: u32,
        dw_flags: u32,
    }

    #[link(name = "wlanapi")]
    extern "system" {
        fn WlanOpenHandle(
            dw_client_version: u32,
            p_reserved: *mut c_void,
            pdw_negotiated_version: *mut u32,
            ph_client_handle: *mut *mut c_void,
        ) -> u32;
        fn WlanCloseHandle(h_client_handle: *mut c_void, p_reserved: *mut c_void) -> u32;
        fn WlanEnumInterfaces(
            h_client_handle: *mut c_void,
            p_reserved: *mut c_void,
            pp_interface_list: *mut *mut WlanInterfaceInfoList,
        ) -> u32;
        fn WlanSetProfile(
            h_client_handle: *mut c_void,
            p_interface_guid: *const Guid,
            dw_flags: u32,
            str_profile_xml: *const u16,
            str_all_user_profile_security: *const u16,
            b_overwrite: i32,
            p_reserved: *mut c_void,
            pdw_reason_code: *mut u32,
        ) -> u32;
        fn WlanConnect(
            h_client_handle: *mut c_void,
            p_interface_guid: *const Guid,
            p_connection_parameters: *const WlanConnectionParameters,
            p_reserved: *mut c_void,
        ) -> u32;
        fn WlanDeleteProfile(
            h_client_handle: *mut c_void,
            p_interface_guid: *const Guid,
            str_profile_name: *const u16,
            p_reserved: *mut c_void,
        ) -> u32;
        fn WlanFreeMemory(p_memory: *mut c_void);
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn with_first_wlan_interface<F>(f: F) -> Result<String, String>
    where
        F: FnOnce(*mut c_void, &Guid) -> Result<String, String>,
    {
        let mut neg_ver = 0u32;
        let mut handle: *mut c_void = ptr::null_mut();
        let rc = unsafe { WlanOpenHandle(2, ptr::null_mut(), &mut neg_ver, &mut handle) };
        if rc != 0 || handle.is_null() {
            return Err(format!("WlanOpenHandle failed (code {rc})"));
        }
        let mut list_ptr: *mut WlanInterfaceInfoList = ptr::null_mut();
        let enum_rc = unsafe { WlanEnumInterfaces(handle, ptr::null_mut(), &mut list_ptr) };
        let res = if enum_rc != 0 || list_ptr.is_null() {
            Err(format!("WlanEnumInterfaces failed (code {enum_rc})"))
        } else {
            let count = unsafe { (*list_ptr).dw_number_of_items };
            if count == 0 {
                Err("No Wi-Fi adapter detected on this PC.".to_string())
            } else {
                let guid = unsafe { (*list_ptr).interface_info[0].interface_guid };
                f(handle, &guid)
            }
        };
        unsafe {
            if !list_ptr.is_null() {
                WlanFreeMemory(list_ptr as *mut c_void);
            }
            WlanCloseHandle(handle, ptr::null_mut());
        }
        res
    }

    pub fn connect_to_wifi(ssid: &str, password: &str) -> Result<String, String> {
        let profile_xml = build_wlan_profile_xml(ssid, password);
        let xml_w = to_wide(&profile_xml);
        let name_w = to_wide(ssid);
        with_first_wlan_interface(|handle, guid| {
            let mut reason = 0u32;
            let set_rc = unsafe {
                WlanSetProfile(
                    handle,
                    guid,
                    WLAN_PROFILE_USER,
                    xml_w.as_ptr(),
                    ptr::null(),
                    1,
                    ptr::null_mut(),
                    &mut reason,
                )
            };
            if set_rc != 0 {
                return Err(format!("WlanSetProfile failed (code {set_rc}, reason {reason})"));
            }
            let params = WlanConnectionParameters {
                wlan_connection_mode: WLAN_CONNECTION_MODE_PROFILE,
                str_profile: name_w.as_ptr(),
                p_dot11_ssid: ptr::null(),
                p_desired_bssid_list: ptr::null(),
                dot11_bss_type: DOT11_BSS_TYPE_INFRASTRUCTURE,
                dw_flags: 0,
            };
            let conn_rc = unsafe { WlanConnect(handle, guid, &params, ptr::null_mut()) };
            if conn_rc != 0 {
                return Err(format!("WlanConnect failed (code {conn_rc})"));
            }
            Ok(format!("Connecting Windows Wi-Fi to '{ssid}'…"))
        })
    }

    pub fn delete_wifi_profile(ssid: &str) -> Result<String, String> {
        let name_w = to_wide(ssid);
        with_first_wlan_interface(|handle, guid| {
            let rc = unsafe { WlanDeleteProfile(handle, guid, name_w.as_ptr(), ptr::null_mut()) };
            Ok(format!("Removed temp profile '{ssid}' (code {rc})"))
        })
    }

    pub fn probe_capabilities() -> PlatformWirelessCaps {
        let mut wifi_direct = false;
        let mut wifi_auto = false;
        if let Ok(res) = with_first_wlan_interface(|_, _| Ok("ok".into())) {
            if res == "ok" {
                wifi_auto = true;
            }
        }
        if let Ok(out) = Command::new("netsh")
            .args(["wlan", "show", "drivers"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            if text.contains("wi-fi direct") || text.contains("hosted network supported  : yes") {
                wifi_direct = true;
            }
        }
        let ble_check = check_ble_supported();

        PlatformWirelessCaps {
            platform: "windows",
            wifi_auto_connect: wifi_auto,
            wifi_direct_supported: wifi_direct,
            windows_hotspot_supported: wifi_auto,
            ble_available: ble_check,
        }
    }

    const XSHARE_SERVICE_GUID: windows::core::GUID =
        windows::core::GUID::from_u128(0x7f8b0001_5832_4a9c_b2e4_9d1a00000001);
    const XSHARE_CHAR_HANDSHAKE_GUID: windows::core::GUID =
        windows::core::GUID::from_u128(0x7f8b0002_5832_4a9c_b2e4_9d1a00000001);
    const XSHARE_CHAR_CREDENTIAL_GUID: windows::core::GUID =
        windows::core::GUID::from_u128(0x7f8b0003_5832_4a9c_b2e4_9d1a00000001);

    fn init_winrt_mta() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }

    fn check_ble_supported() -> bool {
        use windows::Devices::Bluetooth::BluetoothAdapter;
        init_winrt_mta();
        let Ok(op) = BluetoothAdapter::GetDefaultAsync() else {
            return false;
        };
        let Ok(adapter) = op.get() else {
            return false;
        };
        adapter.IsLowEnergySupported().unwrap_or(false)
    }

    pub fn scan_ble(timeout_secs: u64) -> Vec<BleDiscoveredPeer> {
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use windows::Devices::Bluetooth::Advertisement::{
            BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
            BluetoothLEScanningMode,
        };
        use windows::Foundation::TypedEventHandler;

        init_winrt_mta();
        let secs = timeout_secs.clamp(2, 10);
        let Ok(watcher) = BluetoothLEAdvertisementWatcher::new() else {
            return Vec::new();
        };
        // Active scanning requests ScanResponse packets where Android places its Bluetooth name.
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Active);

        let matched: Arc<Mutex<HashMap<u64, i32>>> = Arc::new(Mutex::new(HashMap::new()));
        let names: Arc<Mutex<HashMap<u64, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let matched_cb = Arc::clone(&matched);
        let names_cb = Arc::clone(&names);

        let handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let Ok(addr) = args.BluetoothAddress() else {
                return Ok(());
            };
            let rssi = args.RawSignalStrengthInDBm().unwrap_or(-70) as i32;
            let Ok(adv) = args.Advertisement() else {
                return Ok(());
            };
            if let Ok(local_name) = adv.LocalName() {
                let s = local_name.to_string_lossy();
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    if let Ok(mut map) = names_cb.lock() {
                        map.insert(addr, trimmed.to_string());
                    }
                }
            }
            // Do NOT filter strictly at OS level because ScanResponse packets omit ServiceUuids.
            if let Ok(uuids) = adv.ServiceUuids() {
                if let Ok(count) = uuids.Size() {
                    for i in 0..count {
                        if let Ok(u) = uuids.GetAt(i) {
                            if u == XSHARE_SERVICE_GUID {
                                if let Ok(mut map) = matched_cb.lock() {
                                    map.insert(addr, rssi);
                                }
                                break;
                            }
                        }
                    }
                }
            }
            Ok(())
        });

        let Ok(token) = watcher.Received(&handler) else {
            return Vec::new();
        };
        if watcher.Start().is_err() {
            let _ = watcher.RemoveReceived(token);
            return Vec::new();
        }
        std::thread::sleep(Duration::from_secs(secs));
        let _ = watcher.Stop();
        let _ = watcher.RemoveReceived(token);

        let names_snap = names.lock().map(|m| m.clone()).unwrap_or_default();
        let matched_snap = matched.lock().map(|m| m.clone()).unwrap_or_default();
        matched_snap
            .into_iter()
            .map(|(addr, rssi)| BleDiscoveredPeer {
                name: names_snap
                    .get(&addr)
                    .cloned()
                    .unwrap_or_else(|| "X-Share BLE Device".to_string()),
                address: addr.to_string(),
                rssi,
            })
            .collect()
    }

    pub fn ble_exchange_credentials(ble_address: &str, init_json: &str) -> Result<String, String> {
        use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
        use windows::Devices::Bluetooth::GenericAttributeProfile::{
            GattCommunicationStatus, GattWriteOption,
        };
        use windows::Storage::Streams::{DataReader, DataWriter};

        init_winrt_mta();
        let addr_clean: String = ble_address.trim().chars().filter(|c| c.is_ascii_digit()).collect();
        let addr: u64 = addr_clean
            .parse()
            .map_err(|_| "Invalid BLE device address.".to_string())?;

        let dev = BluetoothLEDevice::FromBluetoothAddressAsync(addr)
            .map_err(|e| format!("BLE device lookup failed: {e}"))?
            .get()
            .map_err(|e| format!("Could not open BLE device: {e}"))?;

        let result = (|| -> Result<String, String> {
            let svcs_res = dev
                .GetGattServicesForUuidWithCacheModeAsync(
                    XSHARE_SERVICE_GUID,
                    BluetoothCacheMode::Uncached,
                )
                .map_err(|e| format!("BLE service discovery start failed: {e}"))?
                .get()
                .map_err(|e| format!("BLE service discovery failed: {e}"))?;
            if svcs_res.Status().map_err(|e| e.to_string())? != GattCommunicationStatus::Success {
                return Err(format!(
                    "BLE service unreachable (status {:?}). Ensure Bluetooth is ON and peer is nearby.",
                    svcs_res.Status().ok()
                ));
            }
            let svcs = svcs_res.Services().map_err(|e| e.to_string())?;
            if svcs.Size().map_err(|e| e.to_string())? < 1 {
                return Err("X-Share BLE GATT service not found on peer.".into());
            }
            let svc = svcs.GetAt(0).map_err(|e| e.to_string())?;

            let gatt_res = (|| -> Result<String, String> {
                let hs_res = svc
                    .GetCharacteristicsForUuidWithCacheModeAsync(
                        XSHARE_CHAR_HANDSHAKE_GUID,
                        BluetoothCacheMode::Uncached,
                    )
                    .map_err(|e| format!("BLE handshake characteristic lookup failed: {e}"))?
                    .get()
                    .map_err(|e| format!("BLE handshake characteristic failed: {e}"))?;
                let hs_chars = hs_res.Characteristics().map_err(|e| e.to_string())?;
                if hs_chars.Size().map_err(|e| e.to_string())? < 1 {
                    return Err("BLE handshake characteristic missing.".into());
                }
                let hs_char = hs_chars.GetAt(0).map_err(|e| e.to_string())?;

                let writer = DataWriter::new().map_err(|e| e.to_string())?;
                writer
                    .WriteBytes(init_json.as_bytes())
                    .map_err(|e| e.to_string())?;
                let buf = writer.DetachBuffer().map_err(|e| e.to_string())?;
                let w_status = hs_char
                    .WriteValueWithOptionAsync(&buf, GattWriteOption::WriteWithResponse)
                    .map_err(|e| format!("BLE handshake write start failed: {e}"))?
                    .get()
                    .map_err(|e| format!("BLE handshake write failed: {e}"))?;
                if w_status != GattCommunicationStatus::Success {
                    return Err(format!("BLE handshake write rejected (status {:?}).", w_status));
                }

                let cred_res = svc
                    .GetCharacteristicsForUuidWithCacheModeAsync(
                        XSHARE_CHAR_CREDENTIAL_GUID,
                        BluetoothCacheMode::Uncached,
                    )
                    .map_err(|e| format!("BLE credential characteristic lookup failed: {e}"))?
                    .get()
                    .map_err(|e| format!("BLE credential characteristic failed: {e}"))?;
                let cred_chars = cred_res.Characteristics().map_err(|e| e.to_string())?;
                if cred_chars.Size().map_err(|e| e.to_string())? < 1 {
                    return Err("BLE credential characteristic missing.".into());
                }
                let cred_char = cred_chars.GetAt(0).map_err(|e| e.to_string())?;

                let r_res = cred_char
                    .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
                    .map_err(|e| format!("BLE credential read start failed: {e}"))?
                    .get()
                    .map_err(|e| format!("BLE credential read failed: {e}"))?;
                if r_res.Status().map_err(|e| e.to_string())? != GattCommunicationStatus::Success {
                    return Err(format!(
                        "BLE credential read rejected (status {:?}).",
                        r_res.Status().ok()
                    ));
                }
                let r_buf = r_res.Value().map_err(|e| e.to_string())?;
                let reader = DataReader::FromBuffer(&r_buf).map_err(|e| e.to_string())?;
                let len = reader.UnconsumedBufferLength().map_err(|e| e.to_string())? as usize;
                let mut out_bytes = vec![0u8; len];
                reader
                    .ReadBytes(&mut out_bytes)
                    .map_err(|e| e.to_string())?;
                let ack = String::from_utf8_lossy(&out_bytes).trim().to_string();
                if ack.is_empty() {
                    return Err("Peer returned empty BLE credential response.".into());
                }
                Ok(ack)
            })();

            let _ = svc.Close();
            gatt_res
        })();

        let _ = dev.Close();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_encode_matches_rfc_vectors() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn wlan_profile_xml_escapes_and_handles_open_vs_wpa2() {
        let open = build_wlan_profile_xml("XShare&Net", "");
        assert!(open.contains("XShare&amp;Net"));
        assert!(open.contains("<authentication>open</authentication>"));
        assert!(!open.contains("sharedKey"));

        let wpa = build_wlan_profile_xml("AndroidShare", "Pass<123>");
        assert!(wpa.contains("<authentication>WPA2PSK</authentication>"));
        assert!(wpa.contains("Pass&lt;123&gt;"));
    }

    #[test]
    fn windows_to_windows_priority_order() {
        let caps = PlatformWirelessCaps {
            platform: "windows",
            wifi_auto_connect: true,
            wifi_direct_supported: true,
            windows_hotspot_supported: true,
            ble_available: true,
        };
        assert_eq!(choose_windows_to_windows_network(true, &caps, false).0, NetworkChoice::ExistingWifi);
        assert_eq!(choose_windows_to_windows_network(false, &caps, false).0, NetworkChoice::WifiDirect);
        let no_wfd = PlatformWirelessCaps { wifi_direct_supported: false, ..caps };
        assert_eq!(choose_windows_to_windows_network(false, &no_wfd, true).0, NetworkChoice::WindowsMobileHotspot);
    }
}
