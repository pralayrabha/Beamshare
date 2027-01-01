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
        let ble_check = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "try { [Windows.Devices.Bluetooth.BluetoothAdapter,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null; $a = [Windows.Devices.Bluetooth.BluetoothAdapter]::GetDefaultAsync().GetAwaiter().GetResult(); if ($a -and $a.IsLowEnergySupported) { 'OK' } } catch {}",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("OK"))
            .unwrap_or(false);

        PlatformWirelessCaps {
            platform: "windows",
            wifi_auto_connect: wifi_auto,
            wifi_direct_supported: wifi_direct,
            windows_hotspot_supported: wifi_auto,
            ble_available: ble_check,
        }
    }

    pub fn scan_ble(timeout_secs: u64) -> Vec<BleDiscoveredPeer> {
        let secs = timeout_secs.clamp(2, 10);
        let script = format!(
            r#"
$ErrorActionPreference='SilentlyContinue'
[Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher,Windows.Devices.Bluetooth.Advertisement,ContentType=WindowsRuntime] > $null
$w = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher]::new()
$uuid = [guid]'7f8b0001-5832-4a9c-b2e4-9d1a00000001'
$found = @{{}}
$w.add_Received({{
  param($s,$e)
  if ($e.Advertisement.ServiceUuids -contains $uuid) {{
    $n = $e.Advertisement.LocalName
    if ([string]::IsNullOrWhiteSpace($n)) {{ $n = 'X-Share BLE Device' }}
    $found[$e.BluetoothAddress.ToString()] = "$n|$($e.BluetoothAddress)|$($e.RawSignalStrengthInDBm)"
  }}
}})
$w.Start()
Start-Sleep -Seconds {secs}
$w.Stop()
$found.Values | ForEach-Object {{ Write-Output $_ }}
"#
        );
        let Ok(out) = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            return Vec::new();
        };
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                let mut parts = line.trim().split('|');
                let name = parts.next()?.to_string();
                let address = parts.next()?.to_string();
                let rssi = parts.next()?.parse::<i32>().unwrap_or(-70);
                Some(BleDiscoveredPeer {
                    name,
                    address,
                    rssi,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
