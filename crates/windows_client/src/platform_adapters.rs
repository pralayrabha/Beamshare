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
        let ble_check = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "try { Add-Type -AssemblyName System.Runtime.WindowsRuntime; $asTask = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]; [Windows.Devices.Bluetooth.BluetoothAdapter,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null; $op = [Windows.Devices.Bluetooth.BluetoothAdapter]::GetDefaultAsync(); $t = $asTask.MakeGenericMethod([Windows.Devices.Bluetooth.BluetoothAdapter]).Invoke($null, @($op)); if ($t.Wait(5000) -and $t.Result -and $t.Result.IsLowEnergySupported) { 'OK' } } catch {}",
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
[Windows.Devices.Bluetooth.Advertisement.BluetoothLEScanningMode,Windows.Devices.Bluetooth.Advertisement,ContentType=WindowsRuntime] > $null
$w = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEAdvertisementWatcher]::new()
$w.ScanningMode = [Windows.Devices.Bluetooth.Advertisement.BluetoothLEScanningMode]::Active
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

    pub fn ble_exchange_credentials(ble_address: &str, init_json: &str) -> Result<String, String> {
        let addr_clean: String = ble_address.trim().chars().filter(|c| c.is_ascii_digit()).collect();
        if addr_clean.is_empty() {
            return Err("Invalid BLE device address.".into());
        }
        let init_b64 = b64_encode(init_json.as_bytes());
        let script = format!(
            r#"
$ErrorActionPreference = 'Stop'
try {{
  Add-Type -AssemblyName System.Runtime.WindowsRuntime
  $asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
  }})[0]
  function Await-Op($op, $resultType) {{
    $t = $asTaskGeneric.MakeGenericMethod($resultType).Invoke($null, @($op))
    if (-not $t.Wait(20000)) {{ throw 'BLE operation timed out' }}
    return $t.Result
  }}

  [Windows.Devices.Bluetooth.BluetoothLEDevice,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceServicesResult,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristicsResult,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Devices.Bluetooth.GenericAttributeProfile.GattReadResult,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Devices.Bluetooth.GenericAttributeProfile.GattWriteResult,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Devices.Bluetooth.GenericAttributeProfile.GattWriteOption,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Devices.Bluetooth.BluetoothCacheMode,Windows.Devices.Bluetooth,ContentType=WindowsRuntime] > $null
  [Windows.Storage.Streams.DataWriter,Windows.Storage.Streams,ContentType=WindowsRuntime] > $null
  [Windows.Storage.Streams.DataReader,Windows.Storage.Streams,ContentType=WindowsRuntime] > $null

  $dev = Await-Op ([Windows.Devices.Bluetooth.BluetoothLEDevice]::FromBluetoothAddressAsync([uint64]{addr_clean})) ([Windows.Devices.Bluetooth.BluetoothLEDevice])
  if (-not $dev) {{ throw 'Could not connect to BLE device' }}
  try {{
    $svcUuid = [guid]'7f8b0001-5832-4a9c-b2e4-9d1a00000001'
    $hsUuid = [guid]'7f8b0002-5832-4a9c-b2e4-9d1a00000001'
    $credUuid = [guid]'7f8b0003-5832-4a9c-b2e4-9d1a00000001'

    $svcsRes = Await-Op ($dev.GetGattServicesForUuidAsync($svcUuid, [Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattDeviceServicesResult])
    if ($svcsRes.Services.Count -lt 1) {{ throw 'X-Share BLE GATT service not found on peer' }}
    $svc = $svcsRes.Services[0]

    $hsRes = Await-Op ($svc.GetCharacteristicsForUuidAsync($hsUuid, [Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristicsResult])
    if ($hsRes.Characteristics.Count -lt 1) {{ throw 'BLE handshake characteristic missing' }}
    $hsChar = $hsRes.Characteristics[0]

    $bytes = [Convert]::FromBase64String('{init_b64}')
    $writer = [Windows.Storage.Streams.DataWriter]::new()
    $writer.WriteBytes($bytes)
    $buf = $writer.DetachBuffer()
    $wRes = Await-Op ($hsChar.WriteValueWithResultAsync($buf, [Windows.Devices.Bluetooth.GenericAttributeProfile.GattWriteOption]::WriteWithResponse)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattWriteResult])
    if ($wRes.Status -ne [Windows.Devices.Bluetooth.GenericAttributeProfile.GattCommunicationStatus]::Success) {{
      throw "BLE handshake write failed ($($wRes.Status))"
    }}

    $credRes = Await-Op ($svc.GetCharacteristicsForUuidAsync($credUuid, [Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattCharacteristicsResult])
    if ($credRes.Characteristics.Count -lt 1) {{ throw 'BLE credential characteristic missing' }}
    $credChar = $credRes.Characteristics[0]

    $rRes = Await-Op ($credChar.ReadValueAsync([Windows.Devices.Bluetooth.BluetoothCacheMode]::Uncached)) ([Windows.Devices.Bluetooth.GenericAttributeProfile.GattReadResult])
    if ($rRes.Status -ne [Windows.Devices.Bluetooth.GenericAttributeProfile.GattCommunicationStatus]::Success) {{
      throw "BLE credential read failed ($($rRes.Status))"
    }}
    $reader = [Windows.Storage.Streams.DataReader]::FromBuffer($rRes.Value)
    $outBytes = New-Object byte[] $reader.UnconsumedBufferLength
    $reader.ReadBytes($outBytes)
    $ack = [System.Text.Encoding]::UTF8.GetString($outBytes)
    Write-Output $ack
  }} finally {{
    $dev.Dispose()
  }}
}} catch {{
  Write-Output ("ERROR:" + $_.Exception.Message)
  exit 1
}}
"#
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed launching Windows BLE helper: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if !out.status.success() || text.starts_with("ERROR:") || text.is_empty() {
            let err_msg = text
                .strip_prefix("ERROR:")
                .unwrap_or(&text)
                .trim()
                .to_string();
            return Err(if !err_msg.is_empty() {
                err_msg
            } else if !stderr.is_empty() {
                stderr
            } else {
                "BLE GATT handshake failed (ensure Bluetooth is ON and peer is nearby).".into()
            });
        }
        Ok(text)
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
