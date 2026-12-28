#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod api;
mod discovery;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use api::ApiClient;
use chrono::{DateTime, Local};
use discovery::{DiscoveredPhone, DiscoveryHandle};
use eframe::egui::{self, Align, Color32, Layout, RichText, Vec2};
use shared::{FileEntry, DEFAULT_PORT};

enum UiMsg {
    Connected {
        client: ApiClient,
        label: String,
        entries: Vec<FileEntry>,
    },
    Listed {
        path: String,
        entries: Vec<FileEntry>,
    },
    Downloaded {
        name: String,
        saved_path: PathBuf,
    },
    Uploaded {
        count: usize,
        dir_path: String,
    },
    Deleted {
        name: String,
        dir_path: String,
    },
    Error(String),
}

struct ExplorerApp {
    discovery: DiscoveryHandle,
    rt: tokio::runtime::Runtime,
    tx: Sender<UiMsg>,
    rx: Receiver<UiMsg>,

    // Login / connection state
    selected_host: String,
    selected_port: String,
    selected_label: String,
    pin_input: String,
    show_pin: bool,
    client: Option<ApiClient>,
    connected_label: String,

    // Explorer state
    current_path: String,
    entries: Vec<FileEntry>,
    busy: Option<String>,
    status_text: Option<(String, bool)>, // (message, is_error)
    pending_delete: Option<FileEntry>,
}

impl ExplorerApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("Failed to create Tokio runtime");
        let (tx, rx) = mpsc::channel();
        Self {
            discovery: DiscoveryHandle::start(),
            rt,
            tx,
            rx,
            selected_host: String::new(),
            selected_port: DEFAULT_PORT.to_string(),
            selected_label: String::new(),
            pin_input: String::new(),
            show_pin: false,
            client: None,
            connected_label: String::new(),
            current_path: String::new(),
            entries: Vec::new(),
            busy: None,
            status_text: None,
            pending_delete: None,
        }
    }

    fn connect(&mut self, ctx: &egui::Context) {
        let host = self.selected_host.trim().to_string();
        if host.is_empty() {
            self.status_text = Some(("Select a discovered phone or enter its IP address.".into(), true));
            return;
        }
        let port: u16 = match self.selected_port.trim().parse() {
            Ok(p) if p > 0 => p,
            _ => {
                self.status_text = Some(("Enter a valid port (default 8080).".into(), true));
                return;
            }
        };
        let pin = self.pin_input.trim().to_string();
        if pin.len() < 4 {
            self.status_text = Some(("Enter the 6-digit PIN shown on your phone.".into(), true));
            return;
        }

        let client = match ApiClient::new(&host, port, &pin) {
            Ok(c) => c,
            Err(e) => {
                self.status_text = Some((e, true));
                return;
            }
        };

        let label = if self.selected_label.trim().is_empty() {
            format!("{host}:{port}")
        } else {
            format!("{} ({host}:{port})", self.selected_label.trim())
        };

        self.busy = Some(format!("Connecting to {label}…"));
        self.status_text = None;
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        self.rt.spawn(async move {
            match client.list_files("").await {
                Ok(entries) => {
                    let _ = tx.send(UiMsg::Connected {
                        client,
                        label,
                        entries,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::Error(e));
                }
            }
            ctx_c.request_repaint();
        });
    }

    fn load_dir(&mut self, ctx: &egui::Context, path: String) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.busy = Some(if path.is_empty() {
            "Loading phone storage…".into()
        } else {
            format!("Opening /{path}…")
        });
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        self.rt.spawn(async move {
            match client.list_files(&path).await {
                Ok(entries) => {
                    let _ = tx.send(UiMsg::Listed { path, entries });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::Error(e));
                }
            }
            ctx_c.request_repaint();
        });
    }

    fn download_and_open(&mut self, ctx: &egui::Context, entry: FileEntry) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.busy = Some(format!("Downloading {}…", entry.name));
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        self.rt.spawn(async move {
            match client.download_file(&entry).await {
                Ok(saved_path) => {
                    let _ = tx.send(UiMsg::Downloaded {
                        name: entry.name,
                        saved_path,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::Error(e));
                }
            }
            ctx_c.request_repaint();
        });
    }

    fn upload_paths(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let files_only: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
        if files_only.is_empty() {
            self.status_text = Some(("Only regular files can be uploaded.".into(), true));
            return;
        }
        let dir_path = self.current_path.clone();
        let count = files_only.len();
        self.busy = Some(format!("Uploading {count} file(s)…"));
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        self.rt.spawn(async move {
            for p in files_only {
                if let Err(e) = client.upload_file(&dir_path, &p).await {
                    let _ = tx.send(UiMsg::Error(e));
                    ctx_c.request_repaint();
                    return;
                }
            }
            let _ = tx.send(UiMsg::Uploaded { count, dir_path });
            ctx_c.request_repaint();
        });
    }

    fn delete_entry(&mut self, ctx: &egui::Context, entry: FileEntry) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let dir_path = self.current_path.clone();
        self.busy = Some(format!("Deleting {}…", entry.name));
        let tx = self.tx.clone();
        let ctx_c = ctx.clone();
        self.rt.spawn(async move {
            match client.delete_entry(&entry.path).await {
                Ok(()) => {
                    let _ = tx.send(UiMsg::Deleted {
                        name: entry.name,
                        dir_path,
                    });
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::Error(e));
                }
            }
            ctx_c.request_repaint();
        });
    }

    fn drain_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            self.busy = None;
            match msg {
                UiMsg::Connected {
                    client,
                    label,
                    entries,
                } => {
                    self.client = Some(client);
                    self.connected_label = label;
                    self.current_path.clear();
                    self.entries = entries;
                    self.status_text = Some(("Connected over local network.".into(), false));
                }
                UiMsg::Listed { path, entries } => {
                    self.current_path = path;
                    self.entries = entries;
                }
                UiMsg::Downloaded { name, saved_path } => {
                    let open_err = open::that(&saved_path).err();
                    if let Some(err) = open_err {
                        self.status_text = Some((
                            format!("Saved {name} to {}, failed to open: {err}", saved_path.display()),
                            true,
                        ));
                    } else {
                        self.status_text = Some((
                            format!("Downloaded & opened {name} ({})", saved_path.display()),
                            false,
                        ));
                    }
                }
                UiMsg::Uploaded { count, dir_path } => {
                    self.status_text = Some((format!("Uploaded {count} file(s)."), false));
                    self.load_dir(ctx, dir_path);
                }
                UiMsg::Deleted { name, dir_path } => {
                    self.status_text = Some((format!("Deleted {name}."), false));
                    self.load_dir(ctx, dir_path);
                }
                UiMsg::Error(err) => {
                    self.status_text = Some((err, true));
                }
            }
        }
    }

    fn render_login(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let phones: Vec<DiscoveredPhone> = self.discovery.list();

        ui.vertical_centered(|ui| {
            ui.add_space(16.0);
            ui.heading(RichText::new("Beamshare Wireless File Explorer").size(26.0).strong());
            ui.label(
                RichText::new("Offline Android → Windows Explorer • _rustphonelink._tcp.local.")
                    .color(Color32::GRAY),
            );
        });
        ui.add_space(18.0);

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(16))
            .corner_radius(egui::CornerRadius::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new("Nearby Phones (mDNS Auto-Discovery)").strong());
                ui.add_space(6.0);
                if phones.is_empty() {
                    ui.label(
                        RichText::new(
                            "Searching for Android devices running Beamshare Explorer on this Wi-Fi or hotspot…",
                        )
                        .italics()
                        .color(Color32::GRAY),
                    );
                } else {
                    for p in &phones {
                        let is_selected = self.selected_host == p.host
                            && self.selected_port == p.port.to_string();
                        let label = format!("📱  {}  —  {}", p.name, p.addr());
                        if ui.selectable_label(is_selected, label).clicked() {
                            self.selected_host = p.host.clone();
                            self.selected_port = p.port.to_string();
                            self.selected_label = p.name.clone();
                        }
                    }
                }
            });

        ui.add_space(12.0);

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(16))
            .corner_radius(egui::CornerRadius::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new("Connect with 6-Digit PIN").strong());
                ui.add_space(8.0);

                egui::Grid::new("login_grid")
                    .num_columns(2)
                    .spacing([12.0, 10.0])
                    .show(ui, |ui| {
                        ui.label("Phone IP:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.selected_host)
                                .hint_text("e.g. 192.168.43.1")
                                .desired_width(220.0),
                        );
                        ui.end_row();

                        ui.label("Port:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.selected_port)
                                .desired_width(100.0),
                        );
                        ui.end_row();

                        ui.label("PIN:");
                        ui.horizontal(|ui| {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.pin_input)
                                    .password(!self.show_pin)
                                    .hint_text("6-digit PIN")
                                    .char_limit(12)
                                    .desired_width(150.0),
                            );
                            if ui.button(if self.show_pin { "Hide" } else { "Show" }).clicked() {
                                self.show_pin = !self.show_pin;
                            }
                            if (resp.has_focus() || resp.lost_focus())
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            {
                                self.connect(ctx);
                            }
                        });
                        ui.end_row();
                    });

                ui.add_space(12.0);
                let enabled = self.busy.is_none();
                if ui
                    .add_enabled(enabled, egui::Button::new(RichText::new("Connect").strong()).min_size(Vec2::new(140.0, 34.0)))
                    .clicked()
                {
                    self.connect(ctx);
                }
            });
    }

    fn render_explorer(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        // Handle drag-and-drop uploads from Windows Explorer
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.upload_paths(ctx, dropped);
        }

        // Top toolbar
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("📱 {}", self.connected_label)).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Disconnect").clicked() {
                    self.client = None;
                    self.entries.clear();
                    self.current_path.clear();
                    self.pending_delete = None;
                    self.status_text = None;
                    return;
                }
                if ui.button("Upload…").clicked() {
                    if let Some(files) = rfd::FileDialog::new().pick_files() {
                        self.upload_paths(ctx, files);
                    }
                }
                if ui.button("Refresh").clicked() {
                    let p = self.current_path.clone();
                    self.load_dir(ctx, p);
                }
            });
        });

        ui.separator();

        // Interactive breadcrumbs
        let mut navigate_to: Option<String> = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.current_path.is_empty(), egui::Button::new("⬆ Up"))
                .clicked()
            {
                let parent = match self.current_path.rsplit_once('/') {
                    Some((p, _)) => p.to_string(),
                    None => String::new(),
                };
                navigate_to = Some(parent);
            }
            if ui.link("Phone").clicked() {
                navigate_to = Some(String::new());
            }
            let mut accum = String::new();
            for part in self.current_path.split('/').filter(|s| !s.is_empty()) {
                ui.label("›");
                if !accum.is_empty() {
                    accum.push('/');
                }
                accum.push_str(part);
                let target = accum.clone();
                if ui.link(part).clicked() {
                    navigate_to = Some(target);
                }
            }
        });

        ui.separator();

        // File table
        let mut open_dir: Option<String> = None;
        let mut dl_entry: Option<FileEntry> = None;
        let mut ask_delete: Option<FileEntry> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.entries.is_empty() {
                    ui.add_space(36.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("This folder is empty. Drag & drop files here to upload.")
                                .color(Color32::GRAY),
                        );
                    });
                } else {
                    egui::Grid::new("file_list_grid")
                        .num_columns(4)
                        .striped(true)
                        .min_col_width(80.0)
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Name").strong());
                            ui.label(RichText::new("Size").strong());
                            ui.label(RichText::new("Modified").strong());
                            ui.label(RichText::new("Actions").strong());
                            ui.end_row();

                            for entry in &self.entries {
                                let icon = if entry.is_dir { "📁" } else { "📄" };
                                let name_resp = ui.add(
                                    egui::Label::new(format!("{icon}  {}", entry.name))
                                        .sense(egui::Sense::click()),
                                );
                                if name_resp.double_clicked() {
                                    if entry.is_dir {
                                        open_dir = Some(entry.path.clone());
                                    } else {
                                        dl_entry = Some(entry.clone());
                                    }
                                }

                                ui.label(if entry.is_dir {
                                    "—".to_string()
                                } else {
                                    format_bytes(entry.size)
                                });
                                ui.label(format_timestamp(entry.modified_timestamp));

                                ui.horizontal(|ui| {
                                    if entry.is_dir {
                                        if ui.small_button("Open").clicked() {
                                            open_dir = Some(entry.path.clone());
                                        }
                                    } else if ui.small_button("Open / Save").clicked() {
                                        dl_entry = Some(entry.clone());
                                    }
                                    if ui
                                        .small_button(
                                            RichText::new("Delete").color(Color32::from_rgb(200, 45, 45)),
                                        )
                                        .clicked()
                                    {
                                        ask_delete = Some(entry.clone());
                                    }
                                });
                                ui.end_row();
                            }
                        });
                }
            });

        if let Some(target) = navigate_to.or(open_dir) {
            self.load_dir(ctx, target);
        }
        if let Some(entry) = dl_entry {
            self.download_and_open(ctx, entry);
        }
        if let Some(entry) = ask_delete {
            self.pending_delete = Some(entry);
        }

        // Visual drag-and-drop overlay when hovering files from Windows Explorer
        if !ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            let screen = ctx.screen_rect();
            painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(37, 99, 235, 110));
            painter.text(
                screen.center(),
                egui::Align2::CENTER_CENTER,
                "Drop files to upload to current folder",
                egui::TextStyle::Heading.resolve(ctx.style().as_ref()),
                Color32::WHITE,
            );
        }

        // Delete confirmation dialog
        if let Some(target) = self.pending_delete.clone() {
            let mut close = false;
            let mut confirm = false;
            egui::Window::new("Confirm Delete")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    let kind = if target.is_dir { "empty folder" } else { "file" };
                    ui.label(format!("Delete {kind} \"{}\" from your phone?", target.name));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                        if ui
                            .button(RichText::new("Delete").color(Color32::from_rgb(220, 38, 38)))
                            .clicked()
                        {
                            confirm = true;
                            close = true;
                        }
                    });
                });
            if confirm {
                self.delete_entry(ctx, target);
            }
            if close {
                self.pending_delete = None;
            }
        }
    }
}

impl eframe::App for ExplorerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages(ctx);

        // Keep discovery list fresh on login screen.
        if self.client.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(800));
        }

        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(ref b) = self.busy {
                    ui.spinner();
                    ui.label(b);
                } else if let Some((ref text, is_err)) = self.status_text {
                    let color = if is_err {
                        Color32::from_rgb(220, 38, 38)
                    } else {
                        Color32::from_rgb(5, 150, 105)
                    };
                    ui.label(RichText::new(text).color(color));
                } else if self.client.is_some() {
                    ui.label(
                        RichText::new(
                            "Double-click files to download & open • Drag & drop files from Windows Explorer to upload",
                        )
                        .color(Color32::GRAY),
                    );
                } else {
                    ui.label(RichText::new("Ready — same Wi-Fi or mobile hotspot, no internet needed.").color(Color32::GRAY));
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.client.is_none() {
                self.render_login(ctx, ui);
            } else {
                self.render_explorer(ctx, ui);
            }
        });
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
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

fn format_timestamp(unix_secs: u64) -> String {
    if unix_secs == 0 {
        return "—".to_string();
    }
    DateTime::from_timestamp(unix_secs as i64, 0)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Beamshare Wireless File Explorer")
            .with_inner_size([960.0, 640.0])
            .with_min_inner_size([620.0, 420.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "Beamshare Wireless File Explorer",
        options,
        Box::new(|cc| Ok(Box::new(ExplorerApp::new(cc)))),
    )
}
