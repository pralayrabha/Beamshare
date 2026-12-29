use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use android_server::mdns::detect_local_ipv4;
use chrono::{Local, TimeZone};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use rand::Rng;
use shared::{FileEntry, DEFAULT_PORT, SERVICE_TYPE};
use tokio::runtime::Runtime;

mod api;
mod discovery;

use api::{ApiClient, TransferProgress};
use discovery::{DiscoveredPhone, DiscoveryHandle};

const GITHUB_REPO_URL: &str = "https://github.com/pralayrabha/Beamshare";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Browse,
    Share,
    Privacy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoveCopyMode {
    Move,
    Copy,
}

struct FolderPickerState {
    mode: MoveCopyMode,
    item: FileEntry,
    path: String,
    folders: Vec<FileEntry>,
    loading: bool,
}

enum AppMsg {
    DirectoryLoaded { path: String, entries: Vec<FileEntry> },
    ConnectFailed(String),
    OpError(String),
    Info(String),
    DownloadFinished { path: PathBuf, opened: bool },
    UploadBatchFinished(usize),
    PickerLoaded { path: String, folders: Vec<FileEntry> },
    MoveCopyFinished { mode: MoveCopyMode, name: String, dest_dir: String },
    Deleted(String),
}

struct PhoneStreamApp {
    rt: Runtime,
    discovery: DiscoveryHandle,
    tx: Sender<AppMsg>,
    rx: Receiver<AppMsg>,

    view: ActiveView,
    menu_open: bool,

    // Client / Browse & Stream state
    host_input: String,
    port_input: String,
    pin_input: String,
    show_pin: bool,
    client: Option<ApiClient>,
    connected_name: String,
    current_path: String,
    entries: Vec<FileEntry>,
    filter_query: String,
    busy: bool,
    error_banner: Option<String>,
    status_note: Option<String>,

    // Context / action modals
    action_entry: Option<FileEntry>,
    pending_delete: Option<FileEntry>,
    folder_picker: Option<FolderPickerState>,

    // Active upload / stream-download progress modal
    progress: Arc<Mutex<Option<TransferProgress>>>,
    active_cancel: Option<Arc<AtomicBool>>,

    // Host / Share Folder state
    share_root: String,
    share_port: String,
    share_running: bool,
    share_pin: String,
    share_ip: String,
    share_error: Option<String>,
}

impl PhoneStreamApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let rt = Runtime::new().expect("Failed to initialize Tokio runtime");
        let discovery = DiscoveryHandle::start();
        let (tx, rx) = mpsc::channel();
        let default_root = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .display()
            .to_string();

        Self {
            rt,
            discovery,
            tx,
            rx,
            view: ActiveView::Browse,
            menu_open: false,
            host_input: String::new(),
            port_input: DEFAULT_PORT.to_string(),
            pin_input: String::new(),
            show_pin: false,
            client: None,
            connected_name: String::new(),
            current_path: String::new(),
            entries: Vec::new(),
            filter_query: String::new(),
            busy: false,
            error_banner: None,
            status_note: None,
            action_entry: None,
            pending_delete: None,
            folder_picker: None,
            progress: Arc::new(Mutex::new(None)),
            active_cancel: None,
            share_root: default_root,
            share_port: DEFAULT_PORT.to_string(),
            share_running: false,
            share_pin: String::new(),
            share_ip: detect_local_ipv4().map(|i| i.to_string()).unwrap_or_default(),
            share_error: None,
        }
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::DirectoryLoaded { path, entries } => {
                    self.busy = false;
                    self.error_banner = None;
                    self.current_path = path;
                    self.entries = entries;
                }
                AppMsg::ConnectFailed(err) => {
                    self.busy = false;
                    self.client = None;
                    self.connected_name.clear();
                    self.error_banner = Some(err);
                }
                AppMsg::OpError(err) => {
                    self.busy = false;
                    self.active_cancel = None;
                    if let Ok(mut g) = self.progress.lock() {
                        *g = None;
                    }
                    if err != "Cancelled" {
                        self.error_banner = Some(err);
                    } else {
                        self.status_note = Some("Cancelled.".to_string());
                    }
                }
                AppMsg::Info(text) => {
                    self.status_note = Some(text);
                }
                AppMsg::DownloadFinished { path, opened } => {
                    self.active_cancel = None;
                    if let Ok(mut g) = self.progress.lock() {
                        *g = None;
                    }
                    if opened {
                        self.status_note = Some(format!(
                            "Opened in default player: {}",
                            path.file_name().and_then(|s| s.to_str()).unwrap_or("file")
                        ));
                    } else {
                        self.status_note = Some(format!("Saved to {}", path.display()));
                    }
                }
                AppMsg::UploadBatchFinished(count) => {
                    self.active_cancel = None;
                    if let Ok(mut g) = self.progress.lock() {
                        *g = None;
                    }
                    self.status_note = Some(format!(
                        "Uploaded {count} file{}.",
                        if count == 1 { "" } else { "s" }
                    ));
                    self.refresh_dir(self.current_path.clone());
                }
                AppMsg::PickerLoaded { path, folders } => {
                    if let Some(ref mut fp) = self.folder_picker {
                        fp.path = path;
                        fp.folders = folders;
                        fp.loading = false;
                    }
                }
                AppMsg::MoveCopyFinished { mode, name, dest_dir } => {
                    self.busy = false;
                    self.folder_picker = None;
                    let verb = if mode == MoveCopyMode::Move { "Moved" } else { "Copied" };
                    let target = if dest_dir.is_empty() { "/".to_string() } else { format!("/{dest_dir}") };
                    self.status_note = Some(format!("{verb} '{name}' → {target}"));
                    self.refresh_dir(self.current_path.clone());
                }
                AppMsg::Deleted(name) => {
                    self.busy = false;
                    self.status_note = Some(format!("Removed '{name}'."));
                    self.refresh_dir(self.current_path.clone());
                }
            }
        }
    }

    fn connect(&mut self, host_override: Option<(String, u16, String)>) {
        let (host, port, label) = if let Some((h, p, n)) = host_override {
            self.host_input = h.clone();
            self.port_input = p.to_string();
            (h, p, n)
        } else {
            let p = self.port_input.trim().parse::<u16>().unwrap_or(DEFAULT_PORT);
            (self.host_input.trim().to_string(), p, "Remote Device".to_string())
        };

        if host.is_empty() {
            self.error_banner = Some("Select a discovered device or enter its IP address.".into());
            return;
        }
        if self.pin_input.trim().len() < 4 {
            self.error_banner = Some("Enter the 6-digit PIN shown on the host device.".into());
            return;
        }

        match ApiClient::new(&host, port, &self.pin_input) {
            Ok(client) => {
                self.error_banner = None;
                self.status_note = None;
                self.busy = true;
                self.connected_name = label;
                let tx = self.tx.clone();
                let c_clone = client.clone();
                self.client = Some(client);
                self.rt.spawn(async move {
                    match c_clone.list_files("").await {
                        Ok(entries) => {
                            let _ = tx.send(AppMsg::DirectoryLoaded {
                                path: String::new(),
                                entries,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppMsg::ConnectFailed(e));
                        }
                    }
                });
            }
            Err(e) => {
                self.error_banner = Some(e);
            }
        }
    }

    fn disconnect(&mut self) {
        self.cancel_active_transfer();
        if let Some(client) = self.client.take() {
            self.rt.spawn(async move {
                client.disconnect().await;
            });
        }
        self.connected_name.clear();
        self.current_path.clear();
        self.entries.clear();
        self.filter_query.clear();
        self.action_entry = None;
        self.pending_delete = None;
        self.folder_picker = None;
        self.error_banner = None;
        self.status_note = Some("Disconnected.".to_string());
    }

    fn cancel_active_transfer(&mut self) {
        if let Some(ref flag) = self.active_cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn refresh_dir(&mut self, rel_path: String) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.busy = true;
        self.error_banner = None;
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.list_files(&rel_path).await {
                Ok(entries) => {
                    let _ = tx.send(AppMsg::DirectoryLoaded { path: rel_path, entries });
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn start_download(&mut self, entry: FileEntry, is_stream: bool, open_after: bool) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.cancel_active_transfer();
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        let progress = self.progress.clone();
        let tx = self.tx.clone();
        self.error_banner = None;
        self.rt.spawn(async move {
            match client.download_file(&entry, is_stream, cancel, progress).await {
                Ok(path) => {
                    let opened = if open_after {
                        open::that(&path).is_ok()
                    } else {
                        false
                    };
                    let _ = tx.send(AppMsg::DownloadFinished { path, opened });
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn start_upload_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.cancel_active_transfer();
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(cancel.clone());
        let progress = self.progress.clone();
        let target_dir = self.current_path.clone();
        let tx = self.tx.clone();
        let total_files = paths.len();
        self.error_banner = None;
        self.rt.spawn(async move {
            let mut uploaded = 0usize;
            for (idx, p) in paths.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(AppMsg::OpError("Cancelled".to_string()));
                    return;
                }
                if !p.is_file() {
                    continue;
                }
                match client
                    .upload_file(&target_dir, &p, idx + 1, total_files, cancel.clone(), progress.clone())
                    .await
                {
                    Ok(_) => uploaded += 1,
                    Err(e) => {
                        let _ = tx.send(AppMsg::OpError(e));
                        return;
                    }
                }
            }
            let _ = tx.send(AppMsg::UploadBatchFinished(uploaded));
        });
    }

    fn open_folder_picker(&mut self, mode: MoveCopyMode, item: FileEntry) {
        self.folder_picker = Some(FolderPickerState {
            mode,
            item,
            path: self.current_path.clone(),
            folders: Vec::new(),
            loading: true,
        });
        self.load_picker_dir(self.current_path.clone());
    }

    fn load_picker_dir(&mut self, path: String) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let exclude = self
            .folder_picker
            .as_ref()
            .map(|fp| fp.item.path.clone())
            .unwrap_or_default();
        if let Some(ref mut fp) = self.folder_picker {
            fp.loading = true;
        }
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.list_files(&path).await {
                Ok(entries) => {
                    let folders = entries
                        .into_iter()
                        .filter(|e| e.is_dir && e.path != exclude)
                        .collect();
                    let _ = tx.send(AppMsg::PickerLoaded { path, folders });
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn confirm_move_copy(&mut self) {
        let Some(fp) = self.folder_picker.take() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        self.busy = true;
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = match fp.mode {
                MoveCopyMode::Move => client.move_entry(&fp.item.path, &fp.path).await,
                MoveCopyMode::Copy => client.copy_entry(&fp.item.path, &fp.path).await,
            };
            match res {
                Ok(_) => {
                    let _ = tx.send(AppMsg::MoveCopyFinished {
                        mode: fp.mode,
                        name: fp.item.name,
                        dest_dir: fp.path,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn delete_entry(&mut self, entry: FileEntry) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.busy = true;
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.delete_entry(&entry.path).await {
                Ok(()) => {
                    let _ = tx.send(AppMsg::Deleted(entry.name));
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn start_share_server(&mut self, force_new_pin: bool) {
        self.share_error = None;
        let port = self.share_port.trim().parse::<u16>().unwrap_or(DEFAULT_PORT);
        let pin = if force_new_pin || self.share_pin.len() < 4 {
            let n: u32 = rand::rngs::OsRng.gen_range(0..1_000_000);
            format!("{n:06}")
        } else {
            self.share_pin.clone()
        };

        match android_server::start_server(self.share_root.trim().to_string(), pin.clone(), port) {
            Ok(()) => {
                self.share_running = true;
                self.share_pin = pin;
                self.share_port = port.to_string();
                self.share_ip = detect_local_ipv4()
                    .map(|i| i.to_string())
                    .unwrap_or_else(|| "0.0.0.0".to_string());
                self.status_note = Some("PhoneStream server started.".to_string());
            }
            Err(e) => {
                self.share_error = Some(e.to_string());
            }
        }
    }

    fn stop_share_server(&mut self) {
        android_server::stop_server();
        self.share_running = false;
        self.status_note = Some("Server stopped.".to_string());
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button(RichText::new("☰").size(18.0)).on_hover_text("Menu").clicked() {
                self.menu_open = !self.menu_open;
            }
            ui.add_space(6.0);
            ui.heading(RichText::new("PhoneStream").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.share_running {
                    let connected = android_server::is_client_connected();
                    let label = if connected {
                        "● Sharing (Connected)"
                    } else {
                        "● Sharing"
                    };
                    ui.label(RichText::new(label).color(Color32::from_rgb(16, 185, 129)).strong());
                }
            });
        });
    }

    fn render_menu_drawer(&mut self, ctx: &egui::Context) {
        if !self.menu_open {
            return;
        }
        egui::SidePanel::left("phonestream_menu")
            .resizable(false)
            .exact_width(220.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.heading("Menu");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("✕").clicked() {
                            self.menu_open = false;
                        }
                    });
                });
                ui.separator();
                ui.add_space(4.0);

                if ui
                    .selectable_label(self.view == ActiveView::Browse, "📂  Browse & Stream")
                    .clicked()
                {
                    self.view = ActiveView::Browse;
                    self.menu_open = false;
                }
                if ui
                    .selectable_label(self.view == ActiveView::Share, "📡  Share Folder")
                    .clicked()
                {
                    self.view = ActiveView::Share;
                    self.menu_open = false;
                }
                ui.separator();
                if ui
                    .selectable_label(self.view == ActiveView::Privacy, "🛡  Privacy & Policy")
                    .clicked()
                {
                    self.view = ActiveView::Privacy;
                    self.menu_open = false;
                }
                if ui.button("💬  Feedback (GitHub)").clicked() {
                    let _ = open::that(GITHUB_REPO_URL);
                    self.menu_open = false;
                }
            });
    }

    fn render_browse_login(&mut self, ui: &mut egui::Ui) {
        let phones: Vec<DiscoveredPhone> = self.discovery.list();
        ui.add_space(8.0);
        ui.heading(RichText::new("Browse & Stream Remote Device").size(22.0).strong());
        ui.label(
            RichText::new(format!("Offline local network • {SERVICE_TYPE}"))
                .color(Color32::GRAY),
        );
        ui.add_space(12.0);

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(14))
            .corner_radius(egui::CornerRadius::same(10))
            .show(ui, |ui| {
                ui.label(RichText::new("Nearby Devices (Auto-Discovery)").strong());
                ui.add_space(6.0);
                if phones.is_empty() {
                    ui.label(
                        RichText::new(
                            "Searching for devices running PhoneStream or Beamshare File Access…",
                        )
                        .italics()
                        .color(Color32::GRAY),
                    );
                } else {
                    for p in &phones {
                        let selected =
                            self.host_input == p.host && self.port_input == p.port.to_string();
                        if ui
                            .selectable_label(selected, format!("📱  {}  ({}:{})", p.name, p.host, p.port))
                            .clicked()
                        {
                            self.host_input = p.host.clone();
                            self.port_input = p.port.to_string();
                            self.connected_name = p.name.clone();
                        }
                    }
                }
            });

        ui.add_space(12.0);
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(14))
            .corner_radius(egui::CornerRadius::same(10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("IP:");
                    ui.add(egui::TextEdit::singleline(&mut self.host_input).hint_text("192.168.43.1").desired_width(180.0));
                    ui.label("Port:");
                    ui.add(egui::TextEdit::singleline(&mut self.port_input).desired_width(70.0));
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("6-Digit PIN:");
                    let pin_edit = egui::TextEdit::singleline(&mut self.pin_input)
                        .password(!self.show_pin)
                        .hint_text("PIN shown on host")
                        .desired_width(160.0);
                    let resp = ui.add(pin_edit);
                    if ui.button(if self.show_pin { "Hide" } else { "Show" }).clicked() {
                        self.show_pin = !self.show_pin;
                    }
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.add_enabled(!self.busy, egui::Button::new("Connect")).clicked() || enter)
                        && !self.busy
                    {
                        self.connect(None);
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Connection address and PIN are hidden automatically once connected.")
                        .small()
                        .color(Color32::GRAY),
                );
            });
    }

    fn render_explorer(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        // Drag-and-drop upload support
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() && self.active_cancel.is_none() {
            self.start_upload_paths(dropped);
        }

        // Connected header — NO address or PIN shown!
        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.connected_name).strong().size(16.0));
            ui.label(RichText::new("● Connected").color(Color32::from_rgb(16, 185, 129)).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(egui::Button::new(RichText::new("Disconnect").color(Color32::WHITE)).fill(Color32::from_rgb(225, 29, 72)))
                    .clicked()
                {
                    self.disconnect();
                }
                if ui.button("↻ Refresh").clicked() {
                    self.refresh_dir(self.current_path.clone());
                }
                if ui
                    .add_enabled(self.active_cancel.is_none(), egui::Button::new("⬆ Upload"))
                    .clicked()
                {
                    if let Some(files) = rfd::FileDialog::new().pick_files() {
                        self.start_upload_paths(files);
                    }
                }
            });
        });

        ui.separator();

        // Breadcrumbs + filter
        ui.horizontal(|ui| {
            if !self.current_path.is_empty() && ui.button("⬆ Up").clicked() {
                let parent = parent_posix(&self.current_path);
                self.refresh_dir(parent);
            }
            if ui.button("Root").clicked() {
                self.refresh_dir(String::new());
            }
            let mut nav_target: Option<String> = None;
            let parts: Vec<String> = self
                .current_path
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            for (i, part) in parts.iter().enumerate() {
                ui.label("›");
                if ui.button(part.as_str()).clicked() {
                    nav_target = Some(parts[..=i].join("/"));
                }
            }
            if let Some(target) = nav_target {
                self.refresh_dir(target);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.filter_query).hint_text("Filter…").desired_width(150.0));
            });
        });

        ui.add_space(6.0);

        let q = self.filter_query.trim().to_lowercase();
        let filtered: Vec<FileEntry> = self
            .entries
            .iter()
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .cloned()
            .collect();

        if self.busy && self.entries.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading folder…");
            });
        } else if filtered.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(28.0);
                ui.label(RichText::new("No files visible in this folder.").strong());
                ui.label(
                    RichText::new("If browsing an Android phone, grant 'All files access' in Android Settings on the phone.")
                        .small()
                        .color(Color32::GRAY),
                );
            });
        } else {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for entry in filtered {
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .corner_radius(egui::CornerRadius::same(8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let icon = if entry.is_dir { "📁" } else { "📄" };
                                let label = format!("{icon}  {}", entry.name);
                                let resp = ui.add(
                                    egui::Label::new(RichText::new(label).strong())
                                        .sense(egui::Sense::click()),
                                );
                                if resp.clicked() {
                                    if entry.is_dir {
                                        self.refresh_dir(entry.path.clone());
                                    } else {
                                        self.action_entry = Some(entry.clone());
                                    }
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.button("Options").clicked() {
                                        self.action_entry = Some(entry.clone());
                                    }
                                    ui.label(
                                        RichText::new(format_ts(entry.modified_timestamp))
                                            .small()
                                            .color(Color32::GRAY),
                                    );
                                    if !entry.is_dir {
                                        ui.label(
                                            RichText::new(format_size(entry.size))
                                                .small()
                                                .monospace()
                                                .color(Color32::GRAY),
                                        );
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            });
        }
    }

    fn render_share_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.heading(RichText::new("Share Any Folder from This PC").size(22.0).strong());
        ui.label(
            RichText::new("Let Android phones or other PCs browse, stream, move, copy, upload, and remove files.")
                .color(Color32::GRAY),
        );
        ui.add_space(12.0);

        if let Some(ref err) = self.share_error {
            ui.colored_label(Color32::from_rgb(220, 38, 38), err);
            ui.add_space(6.0);
        }

        let client_connected = self.share_running && android_server::is_client_connected();

        if client_connected {
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(24))
                .corner_radius(egui::CornerRadius::same(12))
                .stroke(Stroke::new(1.5_f32, Color32::from_rgb(16, 185, 129)))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading(
                            RichText::new("● Connected — File Sharing Active")
                                .color(Color32::from_rgb(16, 185, 129)),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Connection address and PIN are hidden while a device is connected.")
                                .color(Color32::GRAY),
                        );
                        ui.add_space(14.0);
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Stop Server").color(Color32::WHITE))
                                    .fill(Color32::from_rgb(225, 29, 72))
                                    .min_size(Vec2::new(150.0, 36.0)),
                            )
                            .clicked()
                        {
                            self.stop_share_server();
                        }
                    });
                });
            return;
        }

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(16))
            .corner_radius(egui::CornerRadius::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new("Shared Folder:").strong());
                ui.horizontal(|ui| {
                    ui.add_enabled(
                        !self.share_running,
                        egui::TextEdit::singleline(&mut self.share_root).desired_width(420.0),
                    );
                    if ui
                        .add_enabled(!self.share_running, egui::Button::new("Browse…"))
                        .clicked()
                    {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            self.share_root = dir.display().to_string();
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Port:");
                    ui.add_enabled(
                        !self.share_running,
                        egui::TextEdit::singleline(&mut self.share_port).desired_width(80.0),
                    );
                });
                ui.add_space(12.0);

                if self.share_running {
                    ui.label(
                        RichText::new(format!("● Waiting for device ({SERVICE_TYPE})"))
                            .color(Color32::from_rgb(16, 185, 129))
                            .strong(),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Address:").strong());
                        ui.label(RichText::new(format!("{}:{}", self.share_ip, self.share_port)).monospace().size(16.0));
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("PIN:").strong());
                        ui.label(
                            RichText::new(&self.share_pin)
                                .monospace()
                                .size(24.0)
                                .strong()
                                .color(Color32::from_rgb(37, 99, 235)),
                        );
                    });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Stop Server").color(Color32::WHITE))
                                    .fill(Color32::from_rgb(225, 29, 72)),
                            )
                            .clicked()
                        {
                            self.stop_share_server();
                        }
                        if ui.button("↻ New PIN").clicked() {
                            self.start_share_server(true);
                        }
                    });
                } else if ui
                    .add(
                        egui::Button::new(RichText::new("Start Server").color(Color32::WHITE))
                            .fill(Color32::from_rgb(37, 99, 235))
                            .min_size(Vec2::new(140.0, 36.0)),
                    )
                    .clicked()
                {
                    self.start_share_server(true);
                }
            });
    }

    fn render_privacy(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.heading(RichText::new("Privacy & Policy").size(22.0).strong());
        ui.add_space(8.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(16))
                .corner_radius(egui::CornerRadius::same(12))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("We do not collect any type of data.")
                            .strong()
                            .color(Color32::from_rgb(5, 150, 105)),
                    );
                    ui.add_space(6.0);
                    ui.label("PhoneStream does not collect personal information, files, file names, usage analytics, crash logs, tracking identifiers, or telemetry.");
                    ui.add_space(10.0);
                    ui.label(RichText::new("100% Offline Local Transfers").strong());
                    ui.label("All traffic goes directly between your devices over local Wi-Fi or hotspot with no cloud storage or third-party servers.");
                    ui.add_space(10.0);
                    ui.label(RichText::new("Security").strong());
                    ui.label("Access requires a random 6-digit PIN (and stream token for media playback). Connection address and PIN are hidden automatically once devices connect. Use only on trusted Wi-Fi or your personal hotspot.");
                    ui.add_space(10.0);
                    ui.label(RichText::new("Permissions & Local Storage").strong());
                    ui.label("Only the folder you choose to share is accessible to paired devices. Downloaded/cached media stays strictly in your local Downloads or cache folder and can be deleted anytime.");
                    ui.add_space(10.0);
                    ui.label(RichText::new("External Links & Feedback").strong());
                    ui.label("No ads or trackers are embedded. GitHub opens in your browser only when you click Feedback or the repository link below.");
                    ui.add_space(12.0);
                    if ui.button("Open GitHub Repository").clicked() {
                        let _ = open::that(GITHUB_REPO_URL);
                    }
                });
        });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        // 1. File Action Modal (Windows File Explorer-style)
        if let Some(entry) = self.action_entry.clone() {
            egui::Window::new(&entry.name)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(if entry.is_dir {
                            "Folder".to_string()
                        } else {
                            format!("{} • {}", format_size(entry.size), format_ts(entry.modified_timestamp))
                        })
                        .small()
                        .color(Color32::GRAY),
                    );
                    ui.separator();
                    if !entry.is_dir {
                        if ui
                            .add_sized([240.0, 32.0], egui::Button::new("▶  Stream (Open in Default Player)"))
                            .clicked()
                        {
                            self.action_entry = None;
                            self.start_download(entry.clone(), true, true);
                        }
                        if ui
                            .add_sized([240.0, 30.0], egui::Button::new("⬇  Download Copy"))
                            .clicked()
                        {
                            self.action_entry = None;
                            self.start_download(entry.clone(), false, false);
                        }
                    }
                    if ui
                        .add_sized([240.0, 30.0], egui::Button::new("📁  Move to…"))
                        .clicked()
                    {
                        self.action_entry = None;
                        self.open_folder_picker(MoveCopyMode::Move, entry.clone());
                    }
                    if ui
                        .add_sized([240.0, 30.0], egui::Button::new("📋  Copy to…"))
                        .clicked()
                    {
                        self.action_entry = None;
                        self.open_folder_picker(MoveCopyMode::Copy, entry.clone());
                    }
                    if ui
                        .add_sized([240.0, 30.0], egui::Button::new(RichText::new("🗑  Remove").color(Color32::from_rgb(220, 38, 38))))
                        .clicked()
                    {
                        self.action_entry = None;
                        self.pending_delete = Some(entry.clone());
                    }
                    ui.separator();
                    if ui.add_sized([240.0, 28.0], egui::Button::new("Close")).clicked() {
                        self.action_entry = None;
                    }
                });
        }

        // 2. Delete confirmation modal
        if let Some(target) = self.pending_delete.clone() {
            egui::Window::new("Confirm Remove")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Remove '{}'?", target.name));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("Remove").color(Color32::WHITE)).fill(Color32::from_rgb(225, 29, 72)))
                            .clicked()
                        {
                            self.pending_delete = None;
                            self.delete_entry(target);
                        }
                        if ui.button("Cancel").clicked() {
                            self.pending_delete = None;
                        }
                    });
                });
        }

        // 3. Move / Copy folder picker modal
        let mut picker_nav: Option<String> = None;
        let mut picker_confirm = false;
        let mut picker_cancel = false;
        if let Some(ref fp) = self.folder_picker {
            let title = if fp.mode == MoveCopyMode::Move {
                format!("Move '{}'", fp.item.name)
            } else {
                format!("Copy '{}'", fp.item.name)
            };
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .default_width(360.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("Root").clicked() {
                            picker_nav = Some(String::new());
                        }
                        let parts: Vec<&str> = fp.path.split('/').filter(|s| !s.is_empty()).collect();
                        for (i, part) in parts.iter().enumerate() {
                            ui.label("›");
                            if ui.button(*part).clicked() {
                                picker_nav = Some(parts[..=i].join("/"));
                            }
                        }
                    });
                    ui.separator();
                    if fp.loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Loading folders…");
                        });
                    } else if fp.folders.is_empty() {
                        ui.label(RichText::new("No subfolders here.").color(Color32::GRAY));
                    } else {
                        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                            for f in &fp.folders {
                                if ui.button(format!("📁  {}", f.name)).clicked() {
                                    picker_nav = Some(f.path.clone());
                                }
                            }
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        let btn_label = if fp.mode == MoveCopyMode::Move {
                            "Move Here"
                        } else {
                            "Copy Here"
                        };
                        if ui
                            .add(egui::Button::new(RichText::new(btn_label).color(Color32::WHITE)).fill(Color32::from_rgb(37, 99, 235)))
                            .clicked()
                        {
                            picker_confirm = true;
                        }
                        if ui.button("Cancel").clicked() {
                            picker_cancel = true;
                        }
                    });
                });
        }
        if let Some(p) = picker_nav {
            self.load_picker_dir(p);
        } else if picker_confirm {
            self.confirm_move_copy();
        } else if picker_cancel {
            self.folder_picker = None;
        }

        // 4. Upload / Stream-loading live progress pop-up with circular spinner, speed, ETA & Cancel (✕)
        let active_prog = self.progress.lock().ok().and_then(|g| g.clone());
        if let Some(prog) = active_prog {
            let mut cancel_clicked = false;
            let title = if prog.is_upload {
                if prog.total_files > 1 {
                    format!("Uploading ({}/{})", prog.file_index, prog.total_files)
                } else {
                    "Uploading…".to_string()
                }
            } else {
                "Loading media…".to_string()
            };
            egui::Window::new(title)
                .collapsible(false)
                .resizable(false)
                .default_width(340.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&prog.file_name).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("✕").on_hover_text("Cancel").clicked() {
                                cancel_clicked = true;
                            }
                        });
                    });
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Spinner::new().size(44.0));
                    });
                    ui.add_space(10.0);
                    let frac = if prog.total_bytes > 0 {
                        (prog.bytes as f32 / prog.total_bytes as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} / {}", format_size(prog.bytes), format_size(prog.total_bytes)))
                                .small()
                                .monospace(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let speed_str = if prog.speed_bps > 0.0 {
                                format!("{}/s", format_size(prog.speed_bps as u64))
                            } else {
                                "Starting…".to_string()
                            };
                            let eta_str = match prog.eta_secs {
                                Some(0) => " • Almost done".to_string(),
                                Some(s) if s < 60 => format!(" • {s}s left"),
                                Some(s) => format!(" • {}m {}s left", s / 60, s % 60),
                                None => String::new(),
                            };
                            ui.label(RichText::new(format!("{speed_str}{eta_str}")).small().monospace());
                        });
                    });
                    ui.add_space(10.0);
                    ui.vertical_centered(|ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("✕  Cancel").color(Color32::WHITE)).fill(Color32::from_rgb(225, 29, 72)))
                            .clicked()
                        {
                            cancel_clicked = true;
                        }
                    });
                });
            if cancel_clicked {
                self.cancel_active_transfer();
            }
        }
    }
}

impl eframe::App for PhoneStreamApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();
        ctx.request_repaint_after(std::time::Duration::from_millis(150));

        self.render_menu_drawer(ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
            self.render_top_bar(ui);
            ui.separator();

            if let Some(err) = self.error_banner.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::from_rgb(220, 38, 38), err);
                    if ui.button("✕").clicked() {
                        self.error_banner = None;
                    }
                });
            }
            if let Some(note) = self.status_note.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::from_rgb(5, 150, 105), note);
                    if ui.button("✕").clicked() {
                        self.status_note = None;
                    }
                });
            }

            match self.view {
                ActiveView::Browse => {
                    if self.client.is_some() && !self.connected_name.is_empty() && !self.entries.is_empty() {
                        self.render_explorer(ctx, ui);
                    } else if self.client.is_some() && !self.busy {
                        self.render_explorer(ctx, ui);
                    } else {
                        self.render_browse_login(ui);
                    }
                }
                ActiveView::Share => self.render_share_panel(ui),
                ActiveView::Privacy => self.render_privacy(ui),
            }
        });

        self.render_modals(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.share_running {
            android_server::stop_server();
        }
    }
}

fn parent_posix(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((parent, _)) => parent.to_string(),
        None => String::new(),
    }
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

fn format_ts(ts: u64) -> String {
    if ts == 0 {
        return "—".to_string();
    }
    Local
        .timestamp_opt(ts as i64, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("PhoneStream")
            .with_inner_size([1040.0, 700.0])
            .with_min_inner_size([680.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "PhoneStream",
        options,
        Box::new(|cc| Ok(Box::new(PhoneStreamApp::new(cc)))),
    )
}
