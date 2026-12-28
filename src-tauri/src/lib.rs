use std::path::PathBuf;
use std::sync::Arc;

use beamshare_core::{
    AppSettings, BeamshareEngine, DiscoveredDevice, EngineStatus, IncomingRequestNotice,
    SelectedFile, SettingsPatch, TransferSnapshot,
};
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;

pub struct AppState {
    pub engine: Arc<BeamshareEngine>,
}

#[tauri::command]
async fn get_status(state: State<'_, AppState>) -> Result<EngineStatus, String> {
    Ok(state.engine.status().await)
}

#[tauri::command]
async fn set_visibility(enabled: bool, state: State<'_, AppState>) -> Result<bool, String> {
    state
        .engine
        .set_visibility(enabled)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_devices(state: State<'_, AppState>) -> Result<Vec<DiscoveredDevice>, String> {
    Ok(state.engine.list_devices().await)
}

#[tauri::command]
async fn add_manual_device(
    ip: String,
    port: u16,
    name: Option<String>,
    state: State<'_, AppState>,
) -> Result<DiscoveredDevice, String> {
    let trimmed = ip.trim();
    if trimmed.is_empty() {
        return Err("Enter a valid device IP address.".to_string());
    }
    if port == 0 {
        return Err("Enter a valid port number (1-65535).".to_string());
    }
    Ok(state
        .engine
        .add_manual_device(trimmed.to_string(), port, name)
        .await)
}

#[tauri::command]
async fn inspect_files(
    paths: Vec<String>,
    state: State<'_, AppState>,
) -> Result<Vec<SelectedFile>, String> {
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    state
        .engine
        .inspect_files(&path_bufs)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn send_files(
    target_ip: String,
    target_port: u16,
    target_name: String,
    expected_fingerprint: Option<String>,
    files: Vec<SelectedFile>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    if files.is_empty() {
        return Err("Select at least one file before connecting.".to_string());
    }
    let transfer_id = Uuid::new_v4().to_string();
    let engine = state.engine.clone();
    let tid = transfer_id.clone();

    tauri::async_runtime::spawn(async move {
        let _ = engine
            .connections
            .send_files(
                tid,
                target_ip,
                target_port,
                target_name,
                expected_fingerprint,
                files,
            )
            .await;
    });

    Ok(transfer_id)
}

#[tauri::command]
async fn respond_to_request(
    request_id: String,
    accept: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state
        .engine
        .respond_to_request(&request_id, accept)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn cancel_transfer(
    transfer_id: String,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    Ok(state.engine.cancel_transfer(&transfer_id).await)
}

#[tauri::command]
async fn list_transfers(state: State<'_, AppState>) -> Result<Vec<TransferSnapshot>, String> {
    Ok(state.engine.list_transfers().await)
}

#[tauri::command]
async fn list_pending_requests(
    state: State<'_, AppState>,
) -> Result<Vec<IncomingRequestNotice>, String> {
    Ok(state.engine.list_pending_requests().await)
}

#[tauri::command]
async fn update_settings(
    patch: SettingsPatch,
    state: State<'_, AppState>,
) -> Result<AppSettings, String> {
    state
        .engine
        .update_settings(patch)
        .await
        .map_err(|e| e.to_string())
}

fn ensure_writable_initial_settings(app: &AppHandle, config_dir: &PathBuf) {
    let settings_path = config_dir.join("settings.json");
    if settings_path.exists() {
        return;
    }
    let candidate_download = app
        .path()
        .download_dir()
        .or_else(|_| app.path().app_local_data_dir())
        .or_else(|_| app.path().app_data_dir())
        .ok()
        .map(|d| d.join("Beamshare"));

    if let Some(dl_dir) = candidate_download {
        let _ = std::fs::create_dir_all(config_dir);
        let initial = AppSettings {
            download_dir: dl_dir,
            ..Default::default()
        };
        if let Ok(json) = serde_json::to_string_pretty(&initial) {
            let _ = std::fs::write(&settings_path, json);
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let config_dir = app
                .path()
                .app_config_dir()
                .ok()
                .or_else(|| app.path().app_data_dir().ok());

            if let Some(ref cfg) = config_dir {
                ensure_writable_initial_settings(&handle, cfg);
            }

            let engine = tauri::async_runtime::block_on(BeamshareEngine::start(config_dir))
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            let mut rx = engine.subscribe();
            let emit_handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            let _ = emit_handle.emit("beamshare://event", ev);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            app.manage(AppState { engine });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            set_visibility,
            list_devices,
            add_manual_device,
            inspect_files,
            send_files,
            respond_to_request,
            cancel_transfer,
            list_transfers,
            list_pending_requests,
            update_settings,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Beamshare");
}
