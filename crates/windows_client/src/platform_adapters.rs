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

/// Starts advertising this Windows PC over BLE GATT (`XSHARE_SERVICE_GUID`, zero passwords in broadcasts)
/// so nearby Android `Stream Device` radars discover it before Wi-Fi is connected.
pub fn start_ble_host_advertising(host_ip: String, port: u16) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows_impl::start_ble_host(host_ip, port)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (host_ip, port);
        Ok(())
    }
}

/// Stops Windows BLE GATT host advertising when Share Device stops.
pub fn stop_ble_host_advertising() {
    #[cfg(target_os = "windows")]
    {
        windows_impl::stop_ble_host();
    }
}

/// Pauses or resumes active BLE scanning so Windows BT drivers do not return
/// `GattCommunicationStatus::Unreachable` while initiating a GATT connection.
pub fn set_ble_scan_paused(paused: bool) {
    #[cfg(target_os = "windows")]
    {
        windows_impl::set_ble_scan_paused(paused);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = paused;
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

    fn ble_scan_abort_flag() -> &'static std::sync::atomic::AtomicBool {
        static FLAG: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();
        FLAG.get_or_init(|| std::sync::atomic::AtomicBool::new(false))
    }

    pub fn set_ble_scan_paused(paused: bool) {
        ble_scan_abort_flag().store(paused, std::sync::atomic::Ordering::Release);
    }

    pub fn scan_ble(timeout_secs: u64) -> Vec<BleDiscoveredPeer> {
        use std::collections::HashMap;
        use std::sync::atomic::Ordering;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use windows::Devices::Bluetooth::Advertisement::{
            BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
            BluetoothLEScanningMode,
        };
        use windows::Foundation::TypedEventHandler;

        if ble_scan_abort_flag().load(Ordering::Acquire) {
            return Vec::new();
        }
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
        let ticks = secs * 10;
        for _ in 0..ticks {
            if ble_scan_abort_flag().load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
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

    const BLE_PAGE_SIZE: usize = 180;

    fn build_ble_page(full: &[u8], page_idx: usize) -> Vec<u8> {
        if full.is_empty() {
            return Vec::new();
        }
        let total = ((full.len() + BLE_PAGE_SIZE - 1) / BLE_PAGE_SIZE).max(1);
        let idx = page_idx.min(total - 1);
        let start = idx * BLE_PAGE_SIZE;
        let end = (start + BLE_PAGE_SIZE).min(full.len());
        let mut out = format!("{idx}/{total}|").into_bytes();
        out.extend_from_slice(&full[start..end]);
        out
    }

    fn ble_host_slot() -> &'static std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> {
        static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>> =
            std::sync::OnceLock::new();
        SLOT.get_or_init(|| std::sync::Mutex::new(None))
    }

    pub fn stop_ble_host() {
        if let Ok(mut g) = ble_host_slot().lock() {
            if let Some(tx) = g.take() {
                let _ = tx.send(());
            }
        }
    }

    fn generate_ap_credentials() -> (String, String) {
        use rand::Rng;
        const TAG_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut rng = rand::thread_rng();
        let c1 = TAG_CHARS[rng.gen_range(0..TAG_CHARS.len())] as char;
        let c2 = TAG_CHARS[rng.gen_range(0..TAG_CHARS.len())] as char;
        let ssid = format!("DIRECT-{c1}{c2}-XShare");
        let pass: String = (0..8)
            .map(|_| char::from(b'0' + rng.gen_range(0..10)))
            .collect();
        (ssid, pass)
    }

    fn start_windows_wifi_direct_ap() -> Result<
        (
            windows::Devices::WiFiDirect::WiFiDirectAdvertisementPublisher,
            String,
            String,
            String,
        ),
        String,
    > {
        use std::time::{Duration, Instant};
        use windows::core::HSTRING;
        use windows::Devices::WiFiDirect::{
            WiFiDirectAdvertisementListenStateDiscoverability, WiFiDirectAdvertisementPublisher,
            WiFiDirectAdvertisementPublisherStatus,
        };
        use windows::Security::Credentials::PasswordCredential;

        let pre_ips = android_server::mdns::detect_local_ipv4_addrs();
        let (ssid, pass) = generate_ap_credentials();

        let publisher = WiFiDirectAdvertisementPublisher::new()
            .map_err(|e| format!("Wi-Fi Direct publisher init failed: {e}"))?;
        let adv = publisher
            .Advertisement()
            .map_err(|e| format!("Wi-Fi Direct advertisement failed: {e}"))?;
        let _ = adv.SetListenStateDiscoverability(
            WiFiDirectAdvertisementListenStateDiscoverability::Intensive,
        );
        let _ = adv.SetIsAutonomousGroupOwnerEnabled(true);
        let legacy = adv
            .LegacySettings()
            .map_err(|e| format!("Wi-Fi Direct legacy settings unavailable: {e}"))?;
        legacy
            .SetIsEnabled(true)
            .map_err(|e| format!("Wi-Fi Direct legacy enable failed: {e}"))?;
        legacy
            .SetSsid(&HSTRING::from(ssid.as_str()))
            .map_err(|e| format!("Wi-Fi Direct SSID failed: {e}"))?;
        let cred = PasswordCredential::new()
            .map_err(|e| format!("Wi-Fi Direct credential init failed: {e}"))?;
        cred.SetPassword(&HSTRING::from(pass.as_str()))
            .map_err(|e| format!("Wi-Fi Direct passphrase failed: {e}"))?;
        legacy
            .SetPassphrase(&cred)
            .map_err(|e| format!("Wi-Fi Direct set passphrase failed: {e}"))?;
        publisher
            .Start()
            .map_err(|e| format!("Wi-Fi Direct start failed: {e}"))?;

        let status_deadline = Instant::now() + Duration::from_millis(2500);
        loop {
            match publisher.Status() {
                Ok(WiFiDirectAdvertisementPublisherStatus::Started) => break,
                Ok(WiFiDirectAdvertisementPublisherStatus::Aborted) => {
                    let _ = publisher.Stop();
                    return Err("Windows Wi-Fi Direct Legacy AP was aborted by the adapter (check Mobile Hotspot is off).".into());
                }
                _ => {
                    if Instant::now() >= status_deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
        }

        let ip_deadline = Instant::now() + Duration::from_millis(3500);
        let mut ap_ip = String::new();
        while Instant::now() < ip_deadline {
            if let Some(ip) = android_server::mdns::detect_ap_ipv4() {
                ap_ip = ip.to_string();
                break;
            }
            let now_ips = android_server::mdns::detect_local_ipv4_addrs();
            if let Some(new_ip) = now_ips.into_iter().find(|ip| !pre_ips.contains(ip)) {
                ap_ip = new_ip.to_string();
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if ap_ip.is_empty() {
            ap_ip = "192.168.137.1".to_string();
        }
        Ok((publisher, ssid, pass, ap_ip))
    }

    pub fn start_ble_host(host_ip: String, port: u16) -> Result<(), String> {
        use std::sync::mpsc::RecvTimeoutError;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use windows::Devices::Bluetooth::GenericAttributeProfile::{
            GattCharacteristicProperties, GattLocalCharacteristicParameters,
            GattProtectionLevel, GattReadRequestedEventArgs, GattServiceProvider,
            GattServiceProviderAdvertisingParameters, GattWriteRequestedEventArgs,
        };
        use windows::Devices::Bluetooth::BluetoothError;
        use windows::Devices::WiFiDirect::{
            WiFiDirectAdvertisementPublisher, WiFiDirectAdvertisementPublisherStatus,
        };
        use windows::Foundation::TypedEventHandler;
        use windows::Storage::Streams::{DataReader, DataWriter};

        stop_ble_host();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        type ApReply = Option<(String, String, String)>;
        let (ap_req_tx, ap_req_rx) =
            std::sync::mpsc::channel::<std::sync::mpsc::Sender<ApReply>>();
        let ap_req_tx = Arc::new(Mutex::new(ap_req_tx));

        std::thread::Builder::new()
            .name("xshare-win-ble-host".into())
            .spawn(move || {
                init_winrt_mta();
                let setup = (|| -> Result<(
                    GattServiceProvider,
                    windows::Devices::Bluetooth::GenericAttributeProfile::GattLocalService,
                    windows::Devices::Bluetooth::GenericAttributeProfile::GattLocalCharacteristic,
                    windows::Devices::Bluetooth::GenericAttributeProfile::GattLocalCharacteristic,
                ), String> {
                    let prov_res = GattServiceProvider::CreateAsync(XSHARE_SERVICE_GUID)
                        .map_err(|e| format!("BLE GATT provider create failed: {e}"))?
                        .get()
                        .map_err(|e| format!("BLE GATT provider failed: {e}"))?;
                    if prov_res.Error().map_err(|e| e.to_string())? != BluetoothError::Success {
                        return Err(format!(
                            "Windows BLE advertising unavailable ({:?}).",
                            prov_res.Error().ok()
                        ));
                    }
                    let provider = prov_res.ServiceProvider().map_err(|e| e.to_string())?;
                    let svc = provider.Service().map_err(|e| e.to_string())?;

                    let ack_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
                    let page_idx: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));

                    let hs_params = GattLocalCharacteristicParameters::new().map_err(|e| e.to_string())?;
                    let _ = hs_params.SetCharacteristicProperties(GattCharacteristicProperties::Write);
                    let _ = hs_params.SetWriteProtectionLevel(GattProtectionLevel::Plain);
                    let hs_char = svc
                        .CreateCharacteristicAsync(XSHARE_CHAR_HANDSHAKE_GUID, &hs_params)
                        .map_err(|e| e.to_string())?
                        .get()
                        .map_err(|e| e.to_string())?
                        .Characteristic()
                        .map_err(|e| e.to_string())?;

                    let cred_params = GattLocalCharacteristicParameters::new().map_err(|e| e.to_string())?;
                    let _ = cred_params.SetCharacteristicProperties(GattCharacteristicProperties::Read);
                    let _ = cred_params.SetReadProtectionLevel(GattProtectionLevel::Plain);
                    let cred_char = svc
                        .CreateCharacteristicAsync(XSHARE_CHAR_CREDENTIAL_GUID, &cred_params)
                        .map_err(|e| e.to_string())?
                        .get()
                        .map_err(|e| e.to_string())?
                        .Characteristic()
                        .map_err(|e| e.to_string())?;

                    let ack_w = Arc::clone(&ack_buf);
                    let page_w = Arc::clone(&page_idx);
                    let ip_for_w = host_ip.clone();
                    let ap_tx_w = Arc::clone(&ap_req_tx);
                    let hs_handler = TypedEventHandler::<
                        windows::Devices::Bluetooth::GenericAttributeProfile::GattLocalCharacteristic,
                        GattWriteRequestedEventArgs,
                    >::new(move |_sender, args| {
                        let Some(args) = args else { return Ok(()); };
                        let deferral = args.GetDeferral().ok();
                        if let Ok(op) = args.GetRequestAsync() {
                            if let Ok(req) = op.get() {
                                if let Ok(buf) = req.Value() {
                                    if let Ok(reader) = DataReader::FromBuffer(&buf) {
                                        let len = reader.UnconsumedBufferLength().unwrap_or(0) as usize;
                                        let mut bytes = vec![0u8; len];
                                        if reader.ReadBytes(&mut bytes).is_ok() {
                                            let text = String::from_utf8_lossy(&bytes).trim().to_string();
                                            if let Some(rest) = text.strip_prefix("P:") {
                                                if let Ok(mut p) = page_w.lock() {
                                                    *p = rest.parse::<usize>().unwrap_or(0);
                                                }
                                            } else if let Ok(init) = serde_json::from_str::<shared::HandshakeInit>(&text) {
                                                let prefer_ap = serde_json::from_str::<serde_json::Value>(&text)
                                                    .ok()
                                                    .and_then(|v| v.get("prefer_ap").and_then(|b| b.as_bool()))
                                                    .unwrap_or(false);
                                                if let Ok(kx) = android_server::security::EphemeralKeyExchange::generate() {
                                                    let server_pub = kx.public_hex.clone();
                                                    if let Ok((aead_key, pairing_token)) =
                                                        kx.derive_keys(&init.client_pub_x25519_hex, &init.session_id)
                                                    {
                                                        let now = std::time::SystemTime::now()
                                                            .duration_since(std::time::UNIX_EPOCH)
                                                            .map(|d| d.as_secs())
                                                            .unwrap_or(0);
                                                        let expires_unix = now.saturating_add(
                                                            android_server::security::DEFAULT_SESSION_TTL_SECS,
                                                        );
                                                        let tls_fp = android_server::current_tls_fingerprint();
                                                        let live_ip = android_server::mdns::detect_local_ipv4()
                                                            .map(|ip| ip.to_string())
                                                            .unwrap_or_else(|| {
                                                                if ip_for_w != "0.0.0.0" && ip_for_w != "127.0.0.1" {
                                                                    ip_for_w.clone()
                                                                } else {
                                                                    String::new()
                                                                }
                                                            });
                                                        let need_ap = live_ip.is_empty()
                                                            || (prefer_ap && init.platform.eq_ignore_ascii_case("android"));
                                                        let ap_creds = if need_ap {
                                                            let (r_tx, r_rx) = std::sync::mpsc::channel::<ApReply>();
                                                            let sent = ap_tx_w
                                                                .lock()
                                                                .ok()
                                                                .and_then(|tx| tx.send(r_tx).ok())
                                                                .is_some();
                                                            if sent {
                                                                r_rx.recv_timeout(Duration::from_secs(7))
                                                                    .ok()
                                                                    .flatten()
                                                            } else {
                                                                None
                                                            }
                                                        } else {
                                                            None
                                                        };
                                                        let (ssid, password, host_ip_out, network_choice) =
                                                            if let Some((s, pw, ap_ip)) = ap_creds {
                                                                (s, pw, ap_ip, shared::NetworkChoice::WifiDirect)
                                                            } else {
                                                                (
                                                                    String::new(),
                                                                    String::new(),
                                                                    live_ip,
                                                                    shared::NetworkChoice::ExistingWifi,
                                                                )
                                                            };
                                                        let creds = shared::WifiCredentialsPayload {
                                                            session_id: init.session_id.clone(),
                                                            pairing_token: pairing_token.to_string(),
                                                            stream_token: String::new(),
                                                            ssid,
                                                            password,
                                                            host_ip: host_ip_out,
                                                            port,
                                                            tls_fp: tls_fp.clone(),
                                                            expires_unix,
                                                            network_choice,
                                                        };
                                                        if let Ok(encrypted_session) =
                                                            android_server::security::seal_credentials(
                                                                &aead_key,
                                                                &init.session_id,
                                                                &creds,
                                                            )
                                                        {
                                                            let ack = shared::HandshakeAck {
                                                                session_id: init.session_id,
                                                                server_name: android_server::detect_device_name(),
                                                                platform: "windows".to_string(),
                                                                server_pub_x25519_hex: server_pub,
                                                                tls_fp: tls_fp.clone(),
                                                                protocol: shared::PROTOCOL_VERSION,
                                                                expires_unix,
                                                                capabilities:
                                                                    android_server::security::current_capabilities(
                                                                        !tls_fp.is_empty(),
                                                                    ),
                                                                encrypted_session,
                                                            };
                                                            if let Ok(json) = serde_json::to_vec(&ack) {
                                                                if let Ok(mut b) = ack_w.lock() {
                                                                    *b = json;
                                                                }
                                                                if let Ok(mut p) = page_w.lock() {
                                                                    *p = 0;
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                let _ = req.Respond();
                            }
                        }
                        if let Some(d) = deferral {
                            let _ = d.Complete();
                        }
                        Ok(())
                    });
                    let _ = hs_char.WriteRequested(&hs_handler);

                    let ack_r = Arc::clone(&ack_buf);
                    let page_r = Arc::clone(&page_idx);
                    let cred_handler = TypedEventHandler::<
                        windows::Devices::Bluetooth::GenericAttributeProfile::GattLocalCharacteristic,
                        GattReadRequestedEventArgs,
                    >::new(move |_sender, args| {
                        let Some(args) = args else { return Ok(()); };
                        let deferral = args.GetDeferral().ok();
                        if let Ok(op) = args.GetRequestAsync() {
                            if let Ok(req) = op.get() {
                                let offset = req.Offset().unwrap_or(0) as usize;
                                let page_bytes = {
                                    let full = ack_r.lock().map(|g| g.clone()).unwrap_or_default();
                                    let idx = page_r.lock().map(|g| *g).unwrap_or(0);
                                    build_ble_page(&full, idx)
                                };
                                let slice = if offset >= page_bytes.len() {
                                    &[][..]
                                } else {
                                    &page_bytes[offset..]
                                };
                                if let Ok(writer) = DataWriter::new() {
                                    let _ = writer.WriteBytes(slice);
                                    if let Ok(buf) = writer.DetachBuffer() {
                                        let _ = req.RespondWithValue(&buf);
                                    }
                                }
                            }
                        }
                        if let Some(d) = deferral {
                            let _ = d.Complete();
                        }
                        Ok(())
                    });
                    let _ = cred_char.ReadRequested(&cred_handler);

                    let adv_params =
                        GattServiceProviderAdvertisingParameters::new().map_err(|e| e.to_string())?;
                    let _ = adv_params.SetIsConnectable(true);
                    let _ = adv_params.SetIsDiscoverable(true);
                    provider
                        .StartAdvertisingWithParameters(&adv_params)
                        .map_err(|e| format!("Windows BLE advertise start failed: {e}"))?;
                    Ok((provider, svc, hs_char, cred_char))
                })();

                match setup {
                    Ok((provider, _svc, _hs_char, _cred_char)) => {
                        let _ = ready_tx.send(Ok(()));
                        let mut active_ap: Option<(
                            WiFiDirectAdvertisementPublisher,
                            String,
                            String,
                            String,
                        )> = None;
                        loop {
                            match stop_rx.try_recv() {
                                Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                            }
                            match ap_req_rx.recv_timeout(Duration::from_millis(120)) {
                                Ok(reply_tx) => {
                                    let reuse = active_ap.as_ref().and_then(|(pub_ref, s, pw, ip)| {
                                        if pub_ref.Status().ok()
                                            == Some(WiFiDirectAdvertisementPublisherStatus::Started)
                                        {
                                            let live_ap_ip = android_server::mdns::detect_ap_ipv4()
                                                .map(|i| i.to_string())
                                                .unwrap_or_else(|| ip.clone());
                                            Some((s.clone(), pw.clone(), live_ap_ip))
                                        } else {
                                            None
                                        }
                                    });
                                    if let Some(creds) = reuse {
                                        let _ = reply_tx.send(Some(creds));
                                    } else {
                                        if let Some((old_pub, _, _, _)) = active_ap.take() {
                                            let _ = old_pub.Stop();
                                        }
                                        match start_windows_wifi_direct_ap() {
                                            Ok((new_pub, s, pw, ap_ip)) => {
                                                let _ = reply_tx.send(Some((
                                                    s.clone(),
                                                    pw.clone(),
                                                    ap_ip.clone(),
                                                )));
                                                active_ap = Some((new_pub, s, pw, ap_ip));
                                            }
                                            Err(_) => {
                                                let _ = reply_tx.send(None);
                                            }
                                        }
                                    }
                                }
                                Err(RecvTimeoutError::Timeout) => {}
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        if let Some((pub_ref, _, _, _)) = active_ap.take() {
                            let _ = pub_ref.Stop();
                        }
                        let _ = provider.StopAdvertising();
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| format!("Failed starting Windows BLE host thread: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(6)) {
            Ok(Ok(())) => {
                if let Ok(mut g) = ble_host_slot().lock() {
                    *g = Some(stop_tx);
                }
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => {
                let _ = stop_tx.send(());
                Err("Windows BLE host startup timed out.".into())
            }
        }
    }

    pub fn ble_exchange_credentials(ble_address: &str, init_json: &str) -> Result<String, String> {
        let addr_clean: String = ble_address.trim().chars().filter(|c| c.is_ascii_digit()).collect();
        let addr: u64 = addr_clean
            .parse()
            .map_err(|_| "Invalid BLE device address.".to_string())?;
        let init_owned = init_json.to_string();

        // Pause active BLE scans so Windows BT drivers don't fail GATT connect with Unreachable(1).
        set_ble_scan_paused(true);

        // Hard 25s timeout prevents WinRT .get() from ever leaving Windows stuck on "Connecting…".
        let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
        std::thread::Builder::new()
            .name("xshare-ble-gatt-io".into())
            .spawn(move || {
                struct PauseGuard;
                impl Drop for PauseGuard {
                    fn drop(&mut self) {
                        set_ble_scan_paused(false);
                    }
                }
                let _guard = PauseGuard;
                std::thread::sleep(std::time::Duration::from_millis(250));
                let res = ble_exchange_credentials_inner(addr, &init_owned);
                let _ = tx.send(res);
            })
            .map_err(|e| {
                set_ble_scan_paused(false);
                format!("Failed spawning BLE handshake worker: {e}")
            })?;

        match rx.recv_timeout(std::time::Duration::from_secs(25)) {
            Ok(res) => {
                set_ble_scan_paused(false);
                res
            }
            Err(_) => {
                set_ble_scan_paused(false);
                Err(
                    "BLE handshake timed out (25s). Keep both devices close with Bluetooth & Location ON and try again."
                        .into(),
                )
            }
        }
    }

    fn ble_exchange_credentials_inner(addr: u64, init_json: &str) -> Result<String, String> {
        use std::time::Duration;
        use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
        use windows::Devices::Bluetooth::GenericAttributeProfile::{
            GattCommunicationStatus, GattWriteOption,
        };
        use windows::Storage::Streams::{DataReader, DataWriter};

        init_winrt_mta();
        let mut last_unreachable = false;
        let find_service_in = |dev: &BluetoothLEDevice, mode: BluetoothCacheMode| -> Option<windows::Devices::Bluetooth::GenericAttributeProfile::GattDeviceService> {
            // 1. Try UUID-filtered query first
            if let Ok(op) = dev.GetGattServicesForUuidWithCacheModeAsync(XSHARE_SERVICE_GUID, mode) {
                if let Ok(res) = op.get() {
                    if res.Status().ok() == Some(GattCommunicationStatus::Success) {
                        if let Ok(svcs) = res.Services() {
                            if svcs.Size().unwrap_or(0) >= 1 {
                                if let Ok(s) = svcs.GetAt(0) {
                                    return Some(s);
                                }
                            }
                        }
                    }
                }
            }
            // 2. Fallback: full GATT table enumeration (fixes RealmeUI/ColorOS/OneUI returning empty for UUID filter)
            if let Ok(op) = dev.GetGattServicesWithCacheModeAsync(mode) {
                if let Ok(res) = op.get() {
                    if res.Status().ok() == Some(GattCommunicationStatus::Success) {
                        if let Ok(svcs) = res.Services() {
                            let count = svcs.Size().unwrap_or(0);
                            for idx in 0..count {
                                if let Ok(s) = svcs.GetAt(idx) {
                                    if s.Uuid().ok() == Some(XSHARE_SERVICE_GUID) {
                                        return Some(s);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            None
        };

        let (dev, svc) = {
            let mut found = None;
            let mut last_err = String::new();
            for attempt in 0..4 {
                let Ok(dev_op) = BluetoothLEDevice::FromBluetoothAddressAsync(addr) else {
                    last_err = "BLE device lookup failed.".into();
                    break;
                };
                let dev = match dev_op.get() {
                    Ok(d) => d,
                    Err(e) => {
                        last_err = format!("Could not open BLE device: {e}");
                        if attempt < 3 {
                            std::thread::sleep(Duration::from_millis(450 + attempt * 300));
                            continue;
                        }
                        break;
                    }
                };
                if let Some(svc) = find_service_in(&dev, BluetoothCacheMode::Uncached) {
                    found = Some((dev, svc));
                    break;
                }
                if attempt >= 2 {
                    if let Some(svc) = find_service_in(&dev, BluetoothCacheMode::Cached) {
                        found = Some((dev, svc));
                        break;
                    }
                }
                last_unreachable = true;
                last_err = "X-Share BLE GATT service not found on peer (keep Share Device open with Bluetooth ON).".into();
                let _ = dev.Close();
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(500 + attempt * 300));
                }
            }
            match found {
                Some(pair) => pair,
                None => {
                    return Err(if last_unreachable {
                        "UNREACHABLE: Could not find or reach X-Share GATT service on peer. Keep Share Device open on the phone (Bluetooth ON, not already connected to another device), then tap again.".into()
                    } else {
                        last_err
                    });
                }
            }
        };

        let find_char_in = |target_uuid: windows::core::GUID| -> Result<windows::Devices::Bluetooth::GenericAttributeProfile::GattCharacteristic, String> {
            for mode in [BluetoothCacheMode::Uncached, BluetoothCacheMode::Cached] {
                if let Ok(op) = svc.GetCharacteristicsForUuidWithCacheModeAsync(target_uuid, mode) {
                    if let Ok(res) = op.get() {
                        if let Ok(chars) = res.Characteristics() {
                            if chars.Size().unwrap_or(0) >= 1 {
                                if let Ok(c) = chars.GetAt(0) {
                                    return Ok(c);
                                }
                            }
                        }
                    }
                }
                if let Ok(op) = svc.GetCharacteristicsWithCacheModeAsync(mode) {
                    if let Ok(res) = op.get() {
                        if let Ok(chars) = res.Characteristics() {
                            let count = chars.Size().unwrap_or(0);
                            for idx in 0..count {
                                if let Ok(c) = chars.GetAt(idx) {
                                    if c.Uuid().ok() == Some(target_uuid) {
                                        return Ok(c);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err("Required X-Share BLE characteristic missing on peer.".into())
        };

        let result = (|| -> Result<String, String> {
            let gatt_res = (|| -> Result<String, String> {
                let hs_char = find_char_in(XSHARE_CHAR_HANDSHAKE_GUID)?;

                let write_bytes = |data: &[u8]| -> Result<(), String> {
                    let writer = DataWriter::new().map_err(|e| e.to_string())?;
                    writer.WriteBytes(data).map_err(|e| e.to_string())?;
                    let buf = writer.DetachBuffer().map_err(|e| e.to_string())?;
                    let w_status = hs_char
                        .WriteValueWithOptionAsync(&buf, GattWriteOption::WriteWithResponse)
                        .map_err(|e| format!("BLE write start failed: {e}"))?
                        .get()
                        .map_err(|e| format!("BLE write failed: {e}"))?;
                    if w_status != GattCommunicationStatus::Success {
                        return Err(format!("BLE write rejected (status {:?}).", w_status));
                    }
                    Ok(())
                };

                write_bytes(init_json.as_bytes())?;

                let cred_char = find_char_in(XSHARE_CHAR_CREDENTIAL_GUID)?;

                let read_chunk = || -> Result<String, String> {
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
                    reader.ReadBytes(&mut out_bytes).map_err(|e| e.to_string())?;
                    Ok(String::from_utf8_lossy(&out_bytes).to_string())
                };

                let first = read_chunk()?;
                if first.trim().is_empty() {
                    return Err("Peer returned empty BLE credential response.".into());
                }
                if let Some((hdr, body)) = first.split_once('|') {
                    if let Some((idx_s, total_s)) = hdr.split_once('/') {
                        if let (Ok(_idx0), Ok(total)) = (idx_s.parse::<usize>(), total_s.parse::<usize>()) {
                            let mut assembled = String::from(body);
                            for next_idx in 1..total.min(64) {
                                write_bytes(format!("P:{next_idx}").as_bytes())?;
                                let chunk = read_chunk()?;
                                if let Some((_, chunk_body)) = chunk.split_once('|') {
                                    assembled.push_str(chunk_body);
                                } else {
                                    assembled.push_str(&chunk);
                                }
                            }
                            return Ok(assembled.trim().to_string());
                        }
                    }
                }
                Ok(first.trim().to_string())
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
