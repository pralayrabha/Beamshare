#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use android_server::mdns::detect_local_ipv4;
use chrono::{Local, TimeZone};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use shared::{FileEntry, DEFAULT_PORT};
use tokio::runtime::Runtime;

mod api;
mod discovery;
mod media_player;
mod platform_adapters;

use android_server::security::{generate_session_id, open_credentials, EphemeralKeyExchange};
use media_player::{classify_media_kind, spawn_player_window, MediaKind};
use api::{ApiClient, TransferProgress};
use discovery::{DiscoveredPhone, DiscoveryHandle};
use platform_adapters::{
    ble_exchange_encrypted_credentials, connect_to_hotspot_wifi, probe_capabilities,
    remove_temp_hotspot_profile, scan_ble_peers, set_ble_scan_paused, start_ble_host_advertising,
    stop_ble_host_advertising, BleDiscoveredPeer, PlatformWirelessCaps,
};
use shared::{HandshakeAck, HandshakeInit, PROTOCOL_VERSION};

const GITHUB_REPO_URL: &str = "https://github.com/pralayrabha/Beamshare";
const MAX_HISTORY_ITEMS: usize = 500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveView {
    Home,
    Browse,
    Share,
    History,
    Settings,
    Privacy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoveCopyMode {
    Move,
    #[allow(dead_code)]
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AppSettings {
    download_dir: String,
    #[serde(default)]
    theme: ThemeMode,
}

fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("X-Share")
}

fn settings_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("X-Share")
        .join("settings.json")
}

fn legacy_settings_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PhoneStream")
        .join("settings.json")
}

fn load_settings() -> AppSettings {
    std::fs::read_to_string(settings_file_path())
        .or_else(|_| std::fs::read_to_string(legacy_settings_file_path()))
        .ok()
        .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
        .filter(|s| !s.download_dir.trim().is_empty())
        .unwrap_or_else(|| AppSettings {
            download_dir: default_download_dir().display().to_string(),
            theme: ThemeMode::System,
        })
}

fn save_settings(settings: &AppSettings) {
    let path = settings_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec_pretty(settings) {
        let _ = std::fs::write(&path, json);
    }
}

fn folder_display_name(path: &std::path::Path) -> String {
    let full = path.display().to_string();
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        if let Some(parent) = path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()) {
            return format!("{parent}/{name}");
        }
        return name.to_string();
    }
    full
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryEntry {
    action: String, // "live" | "stream" | "download" | "upload" | "move" | "copy"
    file_name: String,
    peer_name: String,
    size: u64,
    detail: String,
    ts_secs: u64,
}

fn history_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("X-Share")
        .join("history.json")
}

fn legacy_history_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PhoneStream")
        .join("history.json")
}

fn load_history() -> Vec<HistoryEntry> {
    std::fs::read_to_string(history_file_path())
        .or_else(|_| std::fs::read_to_string(legacy_history_file_path()))
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<HistoryEntry>>(&raw).ok())
        .unwrap_or_default()
}

fn save_history(items: &[HistoryEntry]) {
    let path = history_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec_pretty(items) {
        let _ = std::fs::write(&path, json);
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[allow(dead_code)]
fn device_icon_emoji(platform: &str) -> &'static str {
    let p = platform.to_lowercase();
    if p.contains("windows") || p.contains("linux") || p.contains("mac") {
        "💻"
    } else {
        "📱"
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Folder,
    Video,
    Image,
    Pdf,
    Audio,
    Archive,
    Apk,
    Code,
    Doc,
    File,
}

struct FileVisual {
    kind: EntryKind,
    badge: String,
    bg: Color32,
    fg: Color32,
}

fn classify_entry(entry: &FileEntry) -> FileVisual {
    if entry.is_dir {
        return FileVisual {
            kind: EntryKind::Folder,
            badge: "FOLDER".to_string(),
            bg: Color32::from_rgb(254, 243, 199),
            fg: Color32::from_rgb(217, 119, 6),
        };
    }
    let ext = entry
        .name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let badge = if ext.is_empty() {
        "FILE".to_string()
    } else {
        ext.to_ascii_uppercase().chars().take(6).collect()
    };
    match ext.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "3gp" => FileVisual {
            kind: EntryKind::Video,
            badge,
            bg: Color32::from_rgb(237, 233, 254),
            fg: Color32::from_rgb(124, 58, 237),
        },
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" => FileVisual {
            kind: EntryKind::Image,
            badge,
            bg: Color32::from_rgb(209, 250, 229),
            fg: Color32::from_rgb(5, 150, 105),
        },
        "pdf" => FileVisual {
            kind: EntryKind::Pdf,
            badge: "PDF".to_string(),
            bg: Color32::from_rgb(255, 228, 230),
            fg: Color32::from_rgb(225, 29, 72),
        },
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac" | "opus" => FileVisual {
            kind: EntryKind::Audio,
            badge,
            bg: Color32::from_rgb(252, 231, 243),
            fg: Color32::from_rgb(219, 39, 119),
        },
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" => FileVisual {
            kind: EntryKind::Archive,
            badge,
            bg: Color32::from_rgb(255, 237, 213),
            fg: Color32::from_rgb(234, 88, 12),
        },
        "apk" => FileVisual {
            kind: EntryKind::Apk,
            badge: "APK".to_string(),
            bg: Color32::from_rgb(209, 250, 229),
            fg: Color32::from_rgb(5, 150, 105),
        },
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "kt" | "java" | "c" | "cpp" | "go" | "json"
        | "toml" | "yaml" | "yml" | "xml" | "html" | "css" | "sh" | "sql" => FileVisual {
            kind: EntryKind::Code,
            badge,
            bg: Color32::from_rgb(224, 231, 255),
            fg: Color32::from_rgb(79, 70, 229),
        },
        "doc" | "docx" | "txt" | "md" | "rtf" | "xls" | "xlsx" | "csv" | "ppt" | "pptx" => {
            FileVisual {
                kind: EntryKind::Doc,
                badge,
                bg: Color32::from_rgb(224, 242, 254),
                fg: Color32::from_rgb(2, 132, 199),
            }
        }
        _ => FileVisual {
            kind: EntryKind::File,
            badge,
            bg: Color32::from_rgb(241, 245, 249),
            fg: Color32::from_rgb(71, 85, 105),
        },
    }
}

/// Paints crisp Material-style vector icons so desktop cards match Android X-Share
/// and never fall back to missing-glyph boxes or hollow outlines.
fn draw_entry_icon(painter: &egui::Painter, center: egui::Pos2, size: f32, kind: EntryKind, fg: Color32) {
    let s = size;
    let half = s * 0.5;
    match kind {
        EntryKind::Folder => {
            let body_top = center.y - s * 0.24;
            let body_bot = center.y + s * 0.34;
            let left = center.x - half * 0.92;
            let right = center.x + half * 0.92;
            // Top-left tab
            let tab_rect = egui::Rect::from_min_max(
                egui::pos2(left, center.y - s * 0.38),
                egui::pos2(center.x - s * 0.04, body_top + s * 0.14),
            );
            painter.rect_filled(tab_rect, egui::CornerRadius::same((s * 0.10).round() as u8), fg);
            // Main rounded body
            let body_rect = egui::Rect::from_min_max(
                egui::pos2(left, body_top),
                egui::pos2(right, body_bot),
            );
            painter.rect_filled(body_rect, egui::CornerRadius::same((s * 0.12).round() as u8), fg);
        }
        EntryKind::Video => {
            let r = egui::Rect::from_center_size(center, egui::vec2(s * 0.90, s * 0.66));
            painter.rect_filled(r, egui::CornerRadius::same((s * 0.12).round() as u8), fg);
            let tri = vec![
                egui::pos2(center.x - s * 0.10, center.y - s * 0.16),
                egui::pos2(center.x - s * 0.10, center.y + s * 0.16),
                egui::pos2(center.x + s * 0.18, center.y),
            ];
            painter.add(egui::Shape::convex_polygon(tri, Color32::WHITE, Stroke::NONE));
        }
        EntryKind::Image => {
            let r = egui::Rect::from_center_size(center, egui::vec2(s * 0.84, s * 0.72));
            painter.rect_filled(r, egui::CornerRadius::same((s * 0.12).round() as u8), fg);
            painter.circle_filled(
                egui::pos2(r.left() + s * 0.24, r.top() + s * 0.22),
                s * 0.08,
                Color32::WHITE,
            );
            let mtn = vec![
                egui::pos2(r.left() + s * 0.10, r.bottom() - s * 0.12),
                egui::pos2(r.left() + s * 0.34, r.bottom() - s * 0.38),
                egui::pos2(r.left() + s * 0.50, r.bottom() - s * 0.24),
                egui::pos2(r.left() + s * 0.64, r.bottom() - s * 0.44),
                egui::pos2(r.right() - s * 0.10, r.bottom() - s * 0.12),
            ];
            painter.add(egui::Shape::convex_polygon(
                vec![mtn[0], mtn[1], egui::pos2(r.left() + s * 0.54, r.bottom() - s * 0.12)],
                Color32::WHITE,
                Stroke::NONE,
            ));
            painter.add(egui::Shape::convex_polygon(
                vec![egui::pos2(r.left() + s * 0.38, r.bottom() - s * 0.12), mtn[3], mtn[4]],
                Color32::WHITE,
                Stroke::NONE,
            ));
        }
        EntryKind::Audio => {
            let stem_x = center.x + s * 0.10;
            painter.line_segment(
                [egui::pos2(stem_x, center.y - s * 0.32), egui::pos2(stem_x, center.y + s * 0.20)],
                Stroke::new((s * 0.10).max(2.0), fg),
            );
            painter.line_segment(
                [egui::pos2(stem_x - s * 0.02, center.y - s * 0.30), egui::pos2(stem_x + s * 0.28, center.y - s * 0.20)],
                Stroke::new((s * 0.11).max(2.2), fg),
            );
            painter.circle_filled(egui::pos2(stem_x - s * 0.08, center.y + s * 0.20), s * 0.15, fg);
        }
        EntryKind::Archive => {
            let r = egui::Rect::from_center_size(center, egui::vec2(s * 0.78, s * 0.78));
            painter.rect_filled(r, egui::CornerRadius::same((s * 0.12).round() as u8), fg);
            for i in 0..4 {
                let y = r.top() + s * 0.10 + i as f32 * s * 0.14;
                let x = if i % 2 == 0 { center.x - s * 0.07 } else { center.x + s * 0.01 };
                painter.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(s * 0.08, s * 0.08)),
                    egui::CornerRadius::same(1),
                    Color32::WHITE,
                );
            }
        }
        EntryKind::Apk => {
            let dome_c = egui::pos2(center.x, center.y + s * 0.04);
            painter.circle_filled(dome_c, s * 0.30, fg);
            let body = egui::Rect::from_min_max(
                egui::pos2(center.x - s * 0.30, center.y + s * 0.02),
                egui::pos2(center.x + s * 0.30, center.y + s * 0.32),
            );
            painter.rect_filled(body, egui::CornerRadius::same((s * 0.08).round() as u8), fg);
            painter.line_segment(
                [egui::pos2(center.x - s * 0.16, center.y - s * 0.18), egui::pos2(center.x - s * 0.26, center.y - s * 0.34)],
                Stroke::new((s * 0.06).max(1.5), fg),
            );
            painter.line_segment(
                [egui::pos2(center.x + s * 0.16, center.y - s * 0.18), egui::pos2(center.x + s * 0.26, center.y - s * 0.34)],
                Stroke::new((s * 0.06).max(1.5), fg),
            );
            painter.circle_filled(egui::pos2(center.x - s * 0.12, center.y - s * 0.04), s * 0.045, Color32::WHITE);
            painter.circle_filled(egui::pos2(center.x + s * 0.12, center.y - s * 0.04), s * 0.045, Color32::WHITE);
        }
        EntryKind::Code => {
            let sw = (s * 0.085).max(1.8);
            let stroke = Stroke::new(sw, fg);
            // <
            painter.line_segment([egui::pos2(center.x - s * 0.18, center.y - s * 0.20), egui::pos2(center.x - s * 0.38, center.y)], stroke);
            painter.line_segment([egui::pos2(center.x - s * 0.38, center.y), egui::pos2(center.x - s * 0.18, center.y + s * 0.20)], stroke);
            // >
            painter.line_segment([egui::pos2(center.x + s * 0.18, center.y - s * 0.20), egui::pos2(center.x + s * 0.38, center.y)], stroke);
            painter.line_segment([egui::pos2(center.x + s * 0.38, center.y), egui::pos2(center.x + s * 0.18, center.y + s * 0.20)], stroke);
            // /
            painter.line_segment([egui::pos2(center.x + s * 0.06, center.y - s * 0.26), egui::pos2(center.x - s * 0.06, center.y + s * 0.26)], stroke);
        }
        EntryKind::Pdf | EntryKind::Doc | EntryKind::File => {
            let r = egui::Rect::from_center_size(center, egui::vec2(s * 0.68, s * 0.84));
            painter.rect_filled(r, egui::CornerRadius::same((s * 0.10).round() as u8), fg);
            // Folded top-right corner notch
            let fold = vec![
                egui::pos2(r.right() - s * 0.22, r.top()),
                egui::pos2(r.right(), r.top()),
                egui::pos2(r.right(), r.top() + s * 0.22),
            ];
            painter.add(egui::Shape::convex_polygon(fold, Color32::from_rgba_unmultiplied(255, 255, 255, 165), Stroke::NONE));
            if kind == EntryKind::Doc || kind == EntryKind::Pdf {
                let line_y0 = r.top() + s * 0.34;
                let line_w = r.width() - s * 0.22;
                for i in 0..3 {
                    let y = line_y0 + i as f32 * s * 0.15;
                    let w = if i == 2 { line_w * 0.62 } else { line_w };
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(r.left() + s * 0.11, y), egui::vec2(w, (s * 0.065).max(1.5))),
                        egui::CornerRadius::same(1),
                        Color32::WHITE,
                    );
                }
            }
        }
    }
}

/// Paints 3 vertically stacked dots (Material MoreVert) to avoid missing glyphs on Windows.
fn paint_more_vert(painter: &egui::Painter, rect: egui::Rect, hovered: bool, dot_color: Color32, hover_bg: Color32) {
    if hovered {
        painter.rect_filled(rect, egui::CornerRadius::same(8), hover_bg);
    }
    let c = rect.center();
    let r = 1.9_f32;
    let dy = 5.2_f32;
    painter.circle_filled(egui::pos2(c.x, c.y - dy), r, dot_color);
    painter.circle_filled(c, r, dot_color);
    painter.circle_filled(egui::pos2(c.x, c.y + dy), r, dot_color);
}

/// Paints a crisp upper-right cross (X) button so modal close controls never render missing glyphs.
fn close_x_button(ui: &mut egui::Ui, _id: impl std::hash::Hash, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 26.0), egui::Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tooltip);
    let painter = ui.painter();
    if resp.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(7),
            Color32::from_rgba_unmultiplied(220, 38, 38, 36),
        );
    }
    let c = rect.center();
    let d = 5.5_f32;
    let color = if resp.hovered() {
        Color32::from_rgb(220, 38, 38)
    } else if ui.visuals().dark_mode {
        Color32::from_rgb(203, 213, 225)
    } else {
        Color32::from_rgb(71, 85, 105)
    };
    let stroke = Stroke::new(1.9_f32, color);
    painter.line_segment([egui::pos2(c.x - d, c.y - d), egui::pos2(c.x + d, c.y + d)], stroke);
    painter.line_segment([egui::pos2(c.x + d, c.y - d), egui::pos2(c.x - d, c.y + d)], stroke);
    resp
}

/// Renders a width-constrained, single-line status/error banner so long filenames or paths
/// truncate cleanly with a hover tooltip and never push toolbar buttons or the grid off-screen.
fn render_status_banner(
    ui: &mut egui::Ui,
    id: &str,
    text: &str,
    fg: Color32,
    bg: Color32,
    border: Color32,
) -> bool {
    let mut dismissed = false;
    let total_w = ui.available_width().max(120.0);
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            let inner_w = (total_w - 22.0).max(80.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.allocate_ui_with_layout(
                Vec2::new(inner_w, 26.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    if close_x_button(ui, id, "Dismiss").clicked() {
                        dismissed = true;
                    }
                    let text_w = ui.available_width().max(40.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_w, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_max_width(text_w);
                            ui.add(
                                egui::Label::new(RichText::new(text).color(fg).strong())
                                    .truncate(),
                            )
                            .on_hover_text(text);
                        },
                    );
                },
            );
        });
    ui.add_space(4.0);
    dismissed
}

fn resolve_dark_mode(ctx: &egui::Context, mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => ctx.system_theme() == Some(egui::Theme::Dark),
    }
}

fn canvas_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(11, 17, 32)
    } else {
        Color32::from_rgb(244, 247, 252)
    }
}

fn surface_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(17, 24, 39)
    } else {
        Color32::WHITE
    }
}

fn card_border(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(38, 49, 68)
    } else {
        Color32::from_rgb(226, 232, 240)
    }
}

fn muted_text(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(148, 163, 184)
    } else {
        Color32::from_rgb(100, 116, 139)
    }
}

fn apply_modern_theme(ctx: &egui::Context, dark: bool) {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let bg = canvas_bg(dark);
    let card = surface_bg(dark);
    let border = card_border(dark);
    let pill = if dark {
        Color32::from_rgb(30, 41, 59)
    } else {
        Color32::from_rgb(241, 245, 249)
    };
    let hover = if dark {
        Color32::from_rgb(51, 65, 85)
    } else {
        Color32::from_rgb(226, 232, 240)
    };
    let text = if dark {
        Color32::from_rgb(241, 245, 249)
    } else {
        Color32::from_rgb(15, 23, 42)
    };
    let accent = if dark {
        Color32::from_rgb(59, 130, 246)
    } else {
        Color32::from_rgb(37, 99, 235)
    };

    visuals.panel_fill = bg;
    visuals.window_fill = card;
    visuals.window_stroke = Stroke::new(1.0_f32, border);
    visuals.window_corner_radius = egui::CornerRadius::same(14);
    visuals.extreme_bg_color = if dark {
        Color32::from_rgb(15, 23, 42)
    } else {
        Color32::from_rgb(248, 250, 252)
    };
    visuals.faint_bg_color = pill;
    visuals.override_text_color = Some(text);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), if dark { 75 } else { 42 });
    visuals.selection.stroke = Stroke::new(1.2_f32, accent);

    visuals.widgets.noninteractive.bg_fill = card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, border);
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(10);

    visuals.widgets.inactive.bg_fill = pill;
    visuals.widgets.inactive.weak_bg_fill = pill;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, border);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(10);

    visuals.widgets.hovered.bg_fill = hover;
    visuals.widgets.hovered.weak_bg_fill = hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, accent);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(10);

    visuals.widgets.active.bg_fill = hover;
    visuals.widgets.active.weak_bg_fill = hover;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, accent);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(10);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(21.0));
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(13.5));
    style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(13.0));
    style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(11.5));
    ctx.set_style(style);
}

fn modern_card(dark: bool, accent_border: Option<Color32>) -> egui::Frame {
    egui::Frame::new()
        .fill(surface_bg(dark))
        .stroke(Stroke::new(
            if accent_border.is_some() { 1.4_f32 } else { 1.0_f32 },
            accent_border.unwrap_or_else(|| card_border(dark)),
        ))
        .corner_radius(egui::CornerRadius::same(16))
        .inner_margin(egui::Margin::same(18))
}

/// Paints a glowing status indicator dot (replaces U+25CF bullet which is missing in egui fonts).
fn paint_status_dot(ui: &mut egui::Ui, color: Color32, pulse: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(12.0, 12.0), egui::Sense::hover());
    let center = rect.center();
    let painter = ui.painter();
    if pulse {
        let t = ui.input(|i| i.time) as f32;
        let phase = (t * 0.8).fract();
        let ring_r = 3.5 + phase * 4.5;
        let alpha = ((1.0 - phase) * 140.0).clamp(0.0, 140.0) as u8;
        painter.circle_filled(
            center,
            ring_r,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
        );
    }
    painter.circle_filled(center, 4.0, color);
}

/// Paints a green status dot that blinks smoothly once every 3 seconds when connected.
fn paint_blink_dot_3s(ui: &mut egui::Ui, color: Color32, tooltip: &str) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(20.0, 20.0), egui::Sense::hover());
    let center = rect.center();
    let painter = ui.painter();
    let t = ui.input(|i| i.time) as f32;
    let cycle = t.rem_euclid(3.0);
    // Blink bright with an expanding glow ring during the first 0.7s of every 3s cycle.
    if cycle < 0.7 {
        let p = cycle / 0.7;
        let ring_r = 4.5 + p * 6.0;
        let alpha = ((1.0 - p) * 180.0).clamp(0.0, 180.0) as u8;
        painter.circle_filled(
            center,
            ring_r,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
        );
        painter.circle_filled(center, 4.8, color);
    } else {
        painter.circle_filled(
            center,
            4.2,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 105),
        );
    }
    resp.on_hover_text(tooltip);
}

fn rail_icon_button(
    ui: &mut egui::Ui,
    active: bool,
    enabled: bool,
    dark: bool,
    tooltip: &str,
    draw_icon: impl FnOnce(&egui::Painter, egui::Pos2, Color32),
) -> egui::Response {
    let size = Vec2::new(42.0, 34.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let accent = Color32::from_rgb(37, 99, 235);
    let bg = if active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), if dark { 68 } else { 32 })
    } else if hovered {
        if dark {
            Color32::from_rgb(51, 65, 85)
        } else {
            Color32::from_rgb(226, 232, 240)
        }
    } else if dark {
        Color32::from_rgb(30, 41, 59)
    } else {
        Color32::from_rgb(241, 245, 249)
    };
    let border = if active {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 150)
    } else {
        Color32::TRANSPARENT
    };
    let fg = if !enabled {
        Color32::from_rgba_unmultiplied(148, 163, 184, 140)
    } else if active {
        accent
    } else if dark {
        Color32::from_rgb(226, 232, 240)
    } else {
        Color32::from_rgb(51, 65, 85)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(10), bg);
    if border != Color32::TRANSPARENT {
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(10),
            Stroke::new(1.2_f32, border),
            egui::StrokeKind::Inside,
        );
    }
    draw_icon(painter, rect.center(), fg);
    resp.on_hover_text(tooltip)
}

fn paint_grid_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let s = 5.2;
    let g = 1.6;
    for (dx, dy) in [(-g - s, -g - s), (g, -g - s), (-g - s, g), (g, g)] {
        let r = egui::Rect::from_min_size(egui::pos2(c.x + dx, c.y + dy), Vec2::new(s, s));
        painter.rect_stroke(r, egui::CornerRadius::same(1), Stroke::new(1.5_f32, color), egui::StrokeKind::Inside);
    }
}

fn paint_list_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    for dy in [-4.8_f32, 0.0, 4.8] {
        painter.circle_filled(egui::pos2(c.x - 6.0, c.y + dy), 1.3, color);
        painter.line_segment(
            [egui::pos2(c.x - 2.5, c.y + dy), egui::pos2(c.x + 7.2, c.y + dy)],
            Stroke::new(1.8_f32, color),
        );
    }
}

fn paint_upload_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.8_f32, color);
    // Upward shaft + arrowhead
    painter.line_segment([egui::pos2(c.x, c.y + 2.5), egui::pos2(c.x, c.y - 6.2)], st);
    painter.line_segment([egui::pos2(c.x - 4.0, c.y - 2.2), egui::pos2(c.x, c.y - 6.2)], st);
    painter.line_segment([egui::pos2(c.x + 4.0, c.y - 2.2), egui::pos2(c.x, c.y - 6.2)], st);
    // Bottom tray
    painter.line_segment([egui::pos2(c.x - 6.8, c.y + 3.0), egui::pos2(c.x - 6.8, c.y + 6.4)], st);
    painter.line_segment([egui::pos2(c.x - 6.8, c.y + 6.4), egui::pos2(c.x + 6.8, c.y + 6.4)], st);
    painter.line_segment([egui::pos2(c.x + 6.8, c.y + 6.4), egui::pos2(c.x + 6.8, c.y + 3.0)], st);
}

fn paint_refresh_icon(painter: &egui::Painter, c: egui::Pos2, color: Color32) {
    let st = Stroke::new(1.8_f32, color);
    let r = 6.2;
    let steps = 18;
    let start_ang = -0.35_f32;
    let sweep = 4.9_f32;
    let pts: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let a = start_ang + sweep * (i as f32 / steps as f32);
            egui::pos2(c.x + a.cos() * r, c.y + a.sin() * r)
        })
        .collect();
    painter.add(egui::Shape::line(pts, st));
    // Arrowhead at end of arc
    let end_ang = start_ang + sweep;
    let tip = egui::pos2(c.x + end_ang.cos() * r, c.y + end_ang.sin() * r);
    let dir = Vec2::new(-end_ang.sin(), end_ang.cos());
    let perp = Vec2::new(-dir.y, dir.x);
    painter.line_segment([tip, tip - dir * 3.8 + perp * 2.8], st);
    painter.line_segment([tip, tip - dir * 3.6 - perp * 2.6], st);
}

const XSHARE_ICON_PNG: &[u8] = include_bytes!("../assets/xshare_icon_256.png");
const XSHARE_LOGO_PNG: &[u8] = include_bytes!("../assets/xshare_logo_128.png");

fn decode_rgba_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.chunks_exact(2) {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &v in raw {
                out.extend_from_slice(&[v, v, v, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    Some((info.width, info.height, rgba))
}

fn load_window_icon() -> Option<egui::IconData> {
    let (width, height, rgba) = decode_rgba_png(XSHARE_ICON_PNG)?;
    Some(egui::IconData { rgba, width, height })
}

fn load_logo_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let (w, h, rgba) = decode_rgba_png(XSHARE_LOGO_PNG)?;
    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    Some(ctx.load_texture("xshare_logo", img, egui::TextureOptions::LINEAR))
}

/// Renders the X-Share brand logo (with a subtle border so the white tile pops on both light and dark UIs).
fn render_brand_logo(ui: &mut egui::Ui, logo: Option<&egui::TextureHandle>, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(size, size), egui::Sense::hover());
    let radius = egui::CornerRadius::same((size * 0.24).round().clamp(4.0, 20.0) as u8);
    if let Some(tex) = logo {
        ui.painter().image(
            tex.id(),
            rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        let border_alpha = if ui.visuals().dark_mode { 48 } else { 26 };
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(15, 23, 42, border_alpha)),
            egui::StrokeKind::Inside,
        );
    } else {
        ui.painter().rect_filled(rect, radius, Color32::WHITE);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0_f32, Color32::from_rgb(203, 213, 225)),
            egui::StrokeKind::Inside,
        );
    }
}

/// Paints an AirDrop-inspired ambient radar (3 expanding waves + rotating scan arc + glowing core).
#[allow(dead_code)]
fn paint_radar_badge(ui: &mut egui::Ui, diameter: f32, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(diameter, diameter), egui::Sense::hover());
    let center = rect.center();
    let max_r = diameter * 0.48;
    let t = ui.input(|i| i.time) as f32;
    let painter = ui.painter();

    // Subtle concentric guide rings
    for factor in [0.42_f32, 0.70_f32, 0.96_f32] {
        painter.circle_stroke(
            center,
            max_r * factor,
            Stroke::new(
                1.0_f32,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 36),
            ),
        );
    }

    // 3 staggered expanding waves
    for idx in 0..3 {
        let phase = ((t * 0.38) + idx as f32 / 3.0).fract();
        let r = max_r * (0.24 + phase * 0.74);
        let alpha = ((1.0 - phase).powf(1.4) * 145.0).clamp(0.0, 145.0) as u8;
        painter.circle_stroke(
            center,
            r,
            Stroke::new(
                2.0_f32,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), alpha),
            ),
        );
    }

    // Rotating scan sweep sector (polygon fan)
    let sweep_angle = t * 1.75;
    let sweep_span = 0.85_f32;
    let steps = 14usize;
    let mut pts = Vec::with_capacity(steps + 2);
    pts.push(center);
    for i in 0..=steps {
        let a = sweep_angle - sweep_span * (i as f32 / steps as f32);
        pts.push(egui::pos2(center.x + a.cos() * (max_r * 0.92), center.y + a.sin() * (max_r * 0.92)));
    }
    painter.add(egui::Shape::convex_polygon(
        pts,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 38),
        Stroke::NONE,
    ));

    // Leading bright sweep line
    let tip = egui::pos2(
        center.x + sweep_angle.cos() * (max_r * 0.92),
        center.y + sweep_angle.sin() * (max_r * 0.92),
    );
    painter.line_segment(
        [center, tip],
        Stroke::new(2.0_f32, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 185)),
    );

    // Central glowing core
    let core_r = diameter * 0.14;
    painter.circle_filled(
        center,
        core_r * 1.45,
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 52),
    );
    painter.circle_filled(center, core_r, accent);
    painter.circle_filled(center, core_r * 0.42, Color32::WHITE);
    ui.ctx().request_repaint();
}

/// Paints a crisp vector phone or laptop icon inside an orbiting orb or connection node.
fn paint_device_glyph_vector(painter: &egui::Painter, center: egui::Pos2, platform: &str, color: Color32, scale: f32) {
    let p = platform.to_lowercase();
    let is_desktop = p.contains("windows") || p.contains("linux") || p.contains("mac");
    let stroke = Stroke::new(1.8_f32, color);
    if is_desktop {
        let screen = egui::Rect::from_center_size(
            egui::pos2(center.x, center.y - 2.0 * scale),
            Vec2::new(18.0 * scale, 12.0 * scale),
        );
        painter.rect_stroke(screen, egui::CornerRadius::same(2), stroke, egui::StrokeKind::Middle);
        painter.line_segment(
            [
                egui::pos2(center.x - 11.5 * scale, center.y + 6.5 * scale),
                egui::pos2(center.x + 11.5 * scale, center.y + 6.5 * scale),
            ],
            stroke,
        );
    } else {
        let body = egui::Rect::from_center_size(center, Vec2::new(12.0 * scale, 20.0 * scale));
        painter.rect_stroke(body, egui::CornerRadius::same(3), stroke, egui::StrokeKind::Middle);
        painter.circle_filled(egui::pos2(center.x, center.y + 6.5 * scale), 1.3 * scale, color);
    }
}

struct RadarPeer {
    name: String,
    platform: String,
    is_ble: bool,
    lan_idx: Option<usize>,
    ble_idx: Option<usize>,
    hover: String,
}

fn build_radar_peers(lan: &[DiscoveredPhone], ble: &[BleDiscoveredPeer]) -> Vec<RadarPeer> {
    let mut out: Vec<RadarPeer> = Vec::with_capacity(lan.len() + ble.len());
    let mut seen_names: Vec<String> = Vec::with_capacity(lan.len());
    for (i, p) in lan.iter().enumerate() {
        seen_names.push(p.name.trim().to_ascii_lowercase());
        out.push(RadarPeer {
            name: p.name.clone(),
            platform: p.platform.clone(),
            is_ble: false,
            lan_idx: Some(i),
            ble_idx: None,
            hover: format!("{} ({}:{})", p.name, p.host, p.port),
        });
    }
    for (i, bp) in ble.iter().enumerate() {
        let key = bp.name.trim().to_ascii_lowercase();
        if !key.is_empty() && seen_names.contains(&key) {
            continue;
        }
        let platform = if bp.name.to_ascii_lowercase().contains("desktop")
            || bp.name.to_ascii_lowercase().contains("win")
            || bp.name.to_ascii_lowercase().contains("-pc")
        {
            "windows".to_string()
        } else {
            "android".to_string()
        };
        out.push(RadarPeer {
            name: bp.name.clone(),
            platform,
            is_ble: true,
            lan_idx: None,
            ble_idx: Some(i),
            hover: format!("{} · BLE ({} dBm) — click to auto-connect", bp.name, bp.rssi),
        });
    }
    out
}

/// Paints a smooth diagonal linear-gradient filled circle using vertex-colored triangles (egui Mesh).
fn paint_gradient_disc(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    c_start: Color32,
    c_end: Color32,
    alpha: u8,
) {
    if radius <= 0.5 || alpha == 0 {
        return;
    }
    let lerp = |a: u8, b: u8, t: f32| -> u8 {
        (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
    };
    let sample_color = |offset: egui::Vec2| -> Color32 {
        // Diagonal gradient from top-left (-r, -r) to bottom-right (+r, +r)
        let u = ((offset.x + offset.y) / (radius * 2.0) * 0.5 + 0.5).clamp(0.0, 1.0);
        Color32::from_rgba_unmultiplied(
            lerp(c_start.r(), c_end.r(), u),
            lerp(c_start.g(), c_end.g(), u),
            lerp(c_start.b(), c_end.b(), u),
            alpha,
        )
    };
    let segments = 56usize;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, sample_color(egui::vec2(0.0, 0.0)));
    for i in 0..=segments {
        let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
        let off = egui::vec2(a.cos() * radius, a.sin() * radius);
        mesh.colored_vertex(center + off, sample_color(off));
    }
    for i in 1..=segments as u32 {
        mesh.add_triangle(0, i, i + 1);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Modern concentric pastel-gradient glowing radar (sky blue -> lavender -> pink) inspired by user reference GIF.
fn paint_pastel_radar_core(painter: &egui::Painter, center: egui::Pos2, max_r: f32, t: f32, dark: bool) {
    let outer_a = if dark { 205 } else { 235 };
    let mid_a = if dark { 225 } else { 245 };
    let inner_a = if dark { 240 } else { 255 };

    // Soft expanding ripple ring behind the 3 main pulsing circles
    for i in 0..2 {
        let phase = ((t * 0.34) + i as f32 * 0.5).fract();
        let rip_r = max_r * (0.48 + phase * 0.62);
        let rip_alpha = ((1.0 - phase).powf(1.5) * if dark { 95.0 } else { 120.0 })
            .clamp(0.0, 255.0) as u8;
        paint_gradient_disc(
            painter,
            center,
            rip_r,
            Color32::from_rgb(142, 184, 255),
            Color32::from_rgb(166, 227, 255),
            rip_alpha,
        );
    }

    // Smooth breathing offsets for outer, middle, and inner pastel circles
    let b1 = 1.0 + (t * 2.0).sin() * 0.045;
    let b2 = 1.0 + (t * 2.0 - 0.8).sin() * 0.055;
    let b3 = 1.0 + (t * 2.0 - 1.6).sin() * 0.065;

    // Outer circle: periwinkle blue -> sky cyan
    paint_gradient_disc(
        painter,
        center,
        max_r * 0.86 * b1,
        Color32::from_rgb(142, 184, 255),
        Color32::from_rgb(168, 228, 255),
        outer_a,
    );
    // Middle circle: soft lavender -> lilac
    paint_gradient_disc(
        painter,
        center,
        max_r * 0.58 * b2,
        Color32::from_rgb(184, 158, 255),
        Color32::from_rgb(212, 174, 255),
        mid_a,
    );
    // Inner circle: pastel orchid -> soft rose pink
    paint_gradient_disc(
        painter,
        center,
        max_r * 0.31 * b3,
        Color32::from_rgb(245, 162, 238),
        Color32::from_rgb(248, 178, 240),
        inner_a,
    );

    // Subtle crisp white center sheen ring so it feels tactile and anchored
    painter.circle_stroke(
        center,
        max_r * 0.14 * b3,
        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 110)),
    );
}

/// Decorative ambient radar shown on the Windows Home screen (no fake named devices).
fn paint_ambient_home_radar(ui: &mut egui::Ui, dark: bool) {
    let t = ui.input(|i| i.time) as f32;
    let side = ui.available_width().clamp(220.0, 320.0);
    let height = 278.0_f32;
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(side, height), egui::Sense::hover());
        let center = rect.center();
        let max_r = (side.min(height) * 0.44).clamp(80.0, 126.0);
        let painter = ui.painter();
        paint_pastel_radar_core(painter, center, max_r, t, dark);
        // Subtle center dot beacon
        painter.circle_filled(center, 5.5, Color32::from_rgba_unmultiplied(255, 255, 255, 235));
    });
}

/// Full AirDrop-inspired radar stage with floating, pulsing device orbs (LAN + BLE) orbiting the beacon.
/// Returns the index of a clicked RadarPeer orb, if any.
fn paint_radar_orbit_stage(
    ui: &mut egui::Ui,
    peers: &[RadarPeer],
    selected_name: &str,
    dark: bool,
) -> Option<usize> {
    let stage_w = ui.available_width().clamp(340.0, 680.0);
    let stage_h = if peers.is_empty() { 290.0 } else { 336.0 };
    let mut clicked_idx = None;
    let t = ui.input(|i| i.time) as f32;
    let accent = Color32::from_rgb(99, 102, 241);
    let cyan = Color32::from_rgb(6, 182, 212);
    let ble_blue = Color32::from_rgb(2, 132, 199);

    ui.vertical_centered(|ui| {
        let (stage_rect, _) = ui.allocate_exact_size(Vec2::new(stage_w, stage_h), egui::Sense::hover());
        let center = stage_rect.center();
        let max_r = if peers.is_empty() { 126.0 } else { 142.0 };
        let painter = ui.painter();

        paint_pastel_radar_core(painter, center, max_r, t, dark);
        painter.circle_filled(center, 5.5, Color32::from_rgba_unmultiplied(255, 255, 255, 235));

        // Orbiting discovered devices (up to 6 evenly spaced around the radar ring)
        let slots: [(f32, f32); 6] = [
            (0.0, -112.0),
            (152.0, -42.0),
            (-152.0, -42.0),
            (120.0, 84.0),
            (-120.0, 84.0),
            (0.0, 112.0),
        ];
        for (idx, p) in peers.iter().take(6).enumerate() {
            let (ox, oy) = slots[idx];
            let bob = ((t * 1.9) + idx as f32 * 1.1).sin() * 3.5;
            let orb_c = egui::pos2(center.x + ox, center.y + oy + bob);
            let selected = !selected_name.is_empty() && selected_name == p.name;
            let hit_rect = egui::Rect::from_center_size(orb_c, Vec2::new(82.0, 82.0));
            let resp = ui
                .interact(hit_rect, ui.make_persistent_id(("radar_orb", idx, &p.name, p.is_ble)), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(&p.hover);

            let scale = if selected {
                1.14
            } else if resp.hovered() {
                1.08
            } else {
                1.0
            };
            let orb_r = 25.0 * scale;
            let ring_color = if selected {
                cyan
            } else if p.is_ble {
                ble_blue
            } else {
                card_border(dark)
            };

            if selected || resp.hovered() || p.is_ble {
                let halo_a = if selected {
                    95
                } else if resp.hovered() {
                    60
                } else {
                    28
                };
                let halo_c = if selected { cyan } else { ble_blue };
                painter.circle_filled(
                    orb_c,
                    orb_r + 8.0,
                    Color32::from_rgba_unmultiplied(halo_c.r(), halo_c.g(), halo_c.b(), halo_a),
                );
            }
            painter.circle_filled(orb_c, orb_r, surface_bg(dark));
            painter.circle_stroke(
                orb_c,
                orb_r,
                Stroke::new(if selected || p.is_ble { 2.4_f32 } else { 1.5_f32 }, ring_color),
            );
            paint_device_glyph_vector(
                painter,
                orb_c,
                &p.platform,
                if selected { cyan } else if p.is_ble { ble_blue } else { accent },
                scale * 1.1,
            );

            let short_name: String = if p.name.chars().count() > 14 {
                format!("{}…", p.name.chars().take(13).collect::<String>())
            } else {
                p.name.clone()
            };
            let pill_text = if p.is_ble {
                format!("{short_name} · BLE")
            } else {
                short_name
            };
            let label_fg = if selected { Color32::WHITE } else { ui.visuals().text_color() };
            let galley = painter.layout_no_wrap(pill_text, egui::FontId::proportional(11.5), label_fg);
            let pill_size = Vec2::new(galley.size().x + 14.0, galley.size().y + 5.0);
            let pill_rect = egui::Rect::from_center_size(
                egui::pos2(orb_c.x, orb_c.y + orb_r + 14.0),
                pill_size,
            );
            painter.rect_filled(
                pill_rect,
                egui::CornerRadius::same(99),
                if selected {
                    accent
                } else if p.is_ble {
                    if dark {
                        Color32::from_rgb(12, 74, 110)
                    } else {
                        Color32::from_rgb(224, 242, 254)
                    }
                } else if dark {
                    Color32::from_rgb(30, 41, 59)
                } else {
                    Color32::from_rgb(241, 245, 249)
                },
            );
            painter.galley(
                egui::pos2(pill_rect.center().x - galley.size().x * 0.5, pill_rect.center().y - galley.size().y * 0.5),
                galley,
                label_fg,
            );

            if resp.clicked() {
                clicked_idx = Some(idx);
            }
        }
        ui.ctx().request_repaint();
    });
    clicked_idx
}

/// Paints an animated glowing connection wave between This PC and the selected Host device.
/// Returns true if the user clicked Cancel.
fn paint_connection_wave(
    ui: &mut egui::Ui,
    receiver_name: &str,
    receiver_platform: &str,
    status_label: &str,
    dark: bool,
) -> bool {
    let w = ui.available_width().clamp(260.0, 460.0);
    let t = ui.input(|i| i.time) as f32;
    let blue = Color32::from_rgb(37, 99, 235);
    let cyan = Color32::from_rgb(6, 182, 212);
    let mut cancelled = false;

    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 96.0), egui::Sense::hover());
        let painter = ui.painter();
        let left_c = egui::pos2(rect.left() + 44.0, rect.center().y - 6.0);
        let right_c = egui::pos2(rect.right() - 44.0, rect.center().y - 6.0);

        // Sender node (This PC)
        painter.circle_filled(left_c, 26.0, surface_bg(dark));
        painter.circle_stroke(left_c, 26.0, Stroke::new(1.8_f32, Color32::from_rgba_unmultiplied(blue.r(), blue.g(), blue.b(), 140)));
        paint_device_glyph_vector(painter, left_c, "windows", blue, 1.0);

        // Flowing wave segments across the middle
        let x0 = left_c.x + 34.0;
        let x1 = right_c.x - 36.0;
        let span = (x1 - x0).max(40.0);
        let mid_y = left_c.y;
        let mut wave_pts = Vec::with_capacity(28);
        for i in 0..=27 {
            let f = i as f32 / 27.0;
            let x = x0 + span * f;
            let y = mid_y + (f * std::f32::consts::TAU - t * 5.0).sin() * 8.0;
            wave_pts.push(egui::pos2(x, y));
        }
        painter.add(egui::Shape::line(
            wave_pts,
            Stroke::new(3.0_f32, Color32::from_rgba_unmultiplied(cyan.r(), cyan.g(), cyan.b(), 165)),
        ));
        // Traveling bright pulse dots
        for k in 0..3 {
            let f = ((t * 0.85) + k as f32 / 3.0).fract();
            let px = x0 + span * f;
            let py = mid_y + (f * std::f32::consts::TAU - t * 5.0).sin() * 8.0;
            painter.circle_filled(egui::pos2(px, py), 4.5, blue);
            painter.circle_filled(egui::pos2(px, py), 2.2, Color32::WHITE);
        }

        // Receiver node (pulsing halo)
        let pulse = ((t * 1.1).sin() * 0.5 + 0.5) * 8.0;
        painter.circle_filled(right_c, 30.0 + pulse, Color32::from_rgba_unmultiplied(cyan.r(), cyan.g(), cyan.b(), 52));
        painter.circle_filled(right_c, 28.0, surface_bg(dark));
        painter.circle_stroke(right_c, 28.0, Stroke::new(2.5_f32, cyan));
        paint_device_glyph_vector(painter, right_c, receiver_platform, blue, 1.12);

        let fg = ui.visuals().text_color();
        let g_left = painter.layout_no_wrap("This PC".to_string(), egui::FontId::proportional(11.0), muted_text(dark));
        painter.galley(egui::pos2(left_c.x - g_left.size().x * 0.5, rect.bottom() - 16.0), g_left, muted_text(dark));
        let lbl: String = if receiver_name.chars().count() > 16 {
            format!("{}…", receiver_name.chars().take(15).collect::<String>())
        } else {
            receiver_name.to_string()
        };
        let g_right = painter.layout_no_wrap(lbl, egui::FontId::proportional(11.5), fg);
        painter.galley(egui::pos2(right_c.x - g_right.size().x * 0.5, rect.bottom() - 16.0), g_right, fg);

        ui.add_space(6.0);
        let text = if status_label.is_empty() {
            "Connecting…"
        } else {
            status_label
        };
        ui.horizontal(|ui| {
            let est_w = (text.len() as f32 * 7.2 + 28.0).clamp(110.0, 360.0);
            let spacer = ((ui.available_width() - est_w) * 0.5).max(0.0);
            ui.add_space(spacer);
            paint_status_dot(ui, cyan, true);
            ui.label(RichText::new(text).color(cyan).strong());
        });
        ui.add_space(8.0);
        if ui
            .add(
                egui::Button::new(RichText::new("×  Cancel").strong())
                    .corner_radius(egui::CornerRadius::same(99))
                    .min_size(Vec2::new(108.0, 30.0)),
            )
            .clicked()
        {
            cancelled = true;
        }
        ui.ctx().request_repaint();
    });
    cancelled
}

fn format_speed_mbps(bytes_per_sec: f64) -> String {
    let mbps = bytes_per_sec / (1024.0 * 1024.0);
    format!("{mbps:.1} MB/s")
}

fn action_meta(action: &str) -> (&'static str, &'static str, Color32) {
    match action {
        "live" | "stream" => ("Live", "from", Color32::from_rgb(220, 38, 38)),
        "download" => ("Downloaded", "from", Color32::from_rgb(5, 150, 105)),
        "upload" => ("Uploaded", "to", Color32::from_rgb(2, 132, 199)),
        "move" => ("Moved", "between", Color32::from_rgb(202, 138, 4)),
        "copy" => ("Copied", "on", Color32::from_rgb(79, 70, 229)),
        _ => ("Action", "on", Color32::GRAY),
    }
}

struct FolderPickerState {
    mode: MoveCopyMode,
    item: FileEntry,
    path: String,
    folders: Vec<FileEntry>,
    loading: bool,
}

struct LocalMovePickerState {
    item: FileEntry,
    dir: PathBuf,
    subfolders: Vec<(String, PathBuf)>,
}

struct ImageViewerState {
    name: String,
    url: String,
    size: u64,
    loading: bool,
    error: Option<String>,
    pending_image: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    dims: Option<[u32; 2]>,
    zoom: f32,
    pan: Vec2,
    fullscreen: bool,
}

enum AppMsg {
    ConnectedSecure {
        gen: u64,
        client: ApiClient,
        entries: Vec<FileEntry>,
        session_id: String,
        stream_token: String,
        peer_name: Option<String>,
        peer_platform: Option<String>,
    },
    ConnectStatus {
        gen: u64,
        note: String,
    },
    CapabilitiesReady(PlatformWirelessCaps),
    BlePeersReady(Vec<BleDiscoveredPeer>),
    BleHostStatus { gen: u64, result: Result<(), String> },
    TempHotspotSsid(String),
    DirectoryLoaded { path: String, entries: Vec<FileEntry> },
    StreamTokenReady(String),
    StreamUrlReady { name: String, size: u64, rel_path: String, url: String },
    ImageLoaded { url: String, result: Result<(egui::ColorImage, [u32; 2]), String> },
    PingOk(String),
    PingFailed(bool), // true = unauthorized/rotated PIN, false = unreachable
    ConnectFailed { gen: u64, err: String },
    OpError(String),
    DownloadFinished { name: String, size: u64, path: PathBuf, dest_label: String },
    LocalMoveFinished { name: String, size: u64, dest_path: PathBuf, dest_label: String, remote_del_err: Option<String> },
    UploadBatchFinished(Vec<(String, u64)>),
    PickerLoaded { path: String, folders: Vec<FileEntry> },
    MoveCopyFinished { mode: MoveCopyMode, name: String, size: u64, dest_dir: String },
    Deleted(String),
}

struct XShareApp {
    rt: Runtime,
    discovery: DiscoveryHandle,
    tx: Sender<AppMsg>,
    rx: Receiver<AppMsg>,
    logo_tex: Option<egui::TextureHandle>,

    view: ActiveView,
    view_history: Vec<ActiveView>,
    menu_open: bool,
    view_grid: bool,
    settings: AppSettings,
    applied_dark: Option<bool>,
    own_name: String,

    // Client / Browse & Stream state
    host_input: String,
    port_input: String,
    manual_mode: bool,
    client: Option<ApiClient>,
    stream_token: String,
    session_id: Option<String>,
    ping_inflight: bool,
    ping_fail_count: u8,
    last_ping_at: std::time::Instant,
    last_host_poll_at: std::time::Instant,
    connected_name: String,
    connected_platform: String,
    current_path: String,
    entries: Vec<FileEntry>,
    filter_query: String,
    busy: bool,
    connect_gen: u64,
    connect_status: String,
    share_ble_gen: Arc<AtomicU64>,
    #[allow(dead_code)]
    ble_host_active: bool,
    #[allow(dead_code)]
    ble_host_error: Option<String>,
    ble_connecting_addr: Option<String>,
    show_tips: bool,
    error_banner: Option<String>,
    status_note: Option<String>,
    status_note_last: Option<String>,
    status_note_set_at: Option<std::time::Instant>,

    // Context / action modals
    action_entry: Option<FileEntry>,
    pending_delete: Option<FileEntry>,
    move_system_choice: Option<FileEntry>,
    folder_picker: Option<FolderPickerState>,
    local_picker: Option<LocalMovePickerState>,
    image_viewer: Option<ImageViewerState>,

    // Active upload / download / move progress modal
    progress: Arc<Mutex<Option<TransferProgress>>>,
    progress_gen: Arc<AtomicU64>,
    active_cancel: Option<Arc<AtomicBool>>,

    // History state
    history: Vec<HistoryEntry>,
    history_filter: String,
    history_query: String,

    // Host / Share Folder state
    share_root: String,
    share_port: String,
    share_running: bool,
    share_ip: String,
    share_error: Option<String>,

    // v2 Platform connection adapters (Windows wlanapi.dll, BLE, W2W Connection Manager)
    platform_caps: PlatformWirelessCaps,
    ble_peers: Vec<BleDiscoveredPeer>,
    ble_peer_seen_at: std::collections::HashMap<String, std::time::Instant>,
    ble_last_scan_finished: Option<std::time::Instant>,
    ble_scanning: bool,
    #[allow(dead_code)]
    w2w_hotspot_approved: bool,
    temp_hotspot_ssid: Option<String>,
}

impl XShareApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let rt = Runtime::new().expect("Failed to initialize Tokio runtime");
        let discovery = DiscoveryHandle::start();
        let (tx, rx) = mpsc::channel();
        let logo_tex = load_logo_texture(&cc.egui_ctx);
        let settings = load_settings();
        let default_root = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .display()
            .to_string();
        let own_name = android_server::detect_device_name();
        let now = std::time::Instant::now();

        let cap_tx = tx.clone();
        std::thread::Builder::new()
            .name("xshare-cap-probe".into())
            .spawn(move || {
                let _ = cap_tx.send(AppMsg::CapabilitiesReady(probe_capabilities()));
            })
            .ok();

        Self {
            rt,
            discovery,
            tx,
            rx,
            logo_tex,
            view: ActiveView::Home,
            view_history: Vec::new(),
            menu_open: false,
            view_grid: true,
            settings,
            applied_dark: None,
            own_name,
            host_input: String::new(),
            port_input: DEFAULT_PORT.to_string(),
            manual_mode: false,
            client: None,
            stream_token: String::new(),
            session_id: None,
            ping_inflight: false,
            ping_fail_count: 0,
            last_ping_at: now,
            last_host_poll_at: now,
            connected_name: String::new(),
            connected_platform: String::new(),
            current_path: String::new(),
            entries: Vec::new(),
            filter_query: String::new(),
            busy: false,
            connect_gen: 0,
            connect_status: String::new(),
            share_ble_gen: Arc::new(AtomicU64::new(0)),
            ble_host_active: false,
            ble_host_error: None,
            ble_connecting_addr: None,
            show_tips: false,
            error_banner: None,
            status_note: None,
            status_note_last: None,
            status_note_set_at: None,
            action_entry: None,
            pending_delete: None,
            move_system_choice: None,
            folder_picker: None,
            local_picker: None,
            image_viewer: None,
            progress: Arc::new(Mutex::new(None)),
            progress_gen: Arc::new(AtomicU64::new(0)),
            active_cancel: None,
            history: load_history(),
            history_filter: "all".to_string(),
            history_query: String::new(),
            share_root: default_root,
            share_port: DEFAULT_PORT.to_string(),
            share_running: false,
            share_ip: detect_local_ipv4().map(|i| i.to_string()).unwrap_or_default(),
            share_error: None,
            platform_caps: PlatformWirelessCaps {
                platform: std::env::consts::OS,
                ..PlatformWirelessCaps::default()
            },
            ble_peers: Vec::new(),
            ble_peer_seen_at: std::collections::HashMap::new(),
            ble_last_scan_finished: None,
            ble_scanning: false,
            w2w_hotspot_approved: false,
            temp_hotspot_ssid: None,
        }
    }

    fn record_history(&mut self, action: &str, file_name: String, size: u64, detail: String) {
        let peer = if self.connected_name.is_empty() {
            "Remote Device".to_string()
        } else {
            self.connected_name.clone()
        };
        let label_pair = format!("{} ↔ {}", peer, self.own_name);
        self.push_history_entry(action, file_name.clone(), label_pair, size, detail.clone());
        if let Some(client) = self.client.clone() {
            let act = action.to_string();
            let own = self.own_name.clone();
            self.rt.spawn(async move {
                client.report_activity(&act, &file_name, size, &own, &detail).await;
            });
        }
    }

    fn push_history_entry(&mut self, action: &str, file_name: String, peer_name: String, size: u64, detail: String) {
        self.history.insert(
            0,
            HistoryEntry {
                action: action.to_string(),
                file_name,
                peer_name,
                size,
                detail,
                ts_secs: now_secs(),
            },
        );
        self.history.truncate(MAX_HISTORY_ITEMS);
        save_history(&self.history);
    }

    fn clear_progress_ui(&mut self) {
        self.progress_gen.fetch_add(1, Ordering::SeqCst);
        self.active_cancel = None;
        if let Ok(mut g) = self.progress.lock() {
            *g = None;
        }
    }

    fn navigate_to(&mut self, next: ActiveView) {
        self.show_tips = false;
        if self.view != next {
            self.view_history.push(self.view);
            if self.view_history.len() > 24 {
                self.view_history.remove(0);
            }
            self.view = next;
        }
    }

    fn navigate_back(&mut self) {
        if self.menu_open {
            self.menu_open = false;
            return;
        }
        if self.show_tips {
            self.show_tips = false;
            return;
        }
        if self.view == ActiveView::Browse {
            if self.pending_delete.is_some() {
                self.pending_delete = None;
                return;
            }
            if self.local_picker.is_some() {
                self.local_picker = None;
                return;
            }
            if self.folder_picker.is_some() {
                self.folder_picker = None;
                return;
            }
            if self.move_system_choice.is_some() {
                self.move_system_choice = None;
                return;
            }
            if self.action_entry.is_some() {
                self.action_entry = None;
                return;
            }
            if self.client.is_some() && !self.busy {
                if !self.current_path.is_empty() {
                    let parent = parent_posix(&self.current_path);
                    self.refresh_dir(parent);
                } else {
                    self.disconnect();
                }
                return;
            }
            if self.client.is_some() && self.busy {
                self.client = None;
                self.busy = false;
                self.error_banner = None;
                return;
            }
            if self.manual_mode {
                self.error_banner = None;
                self.manual_mode = false;
                return;
            }
        }
        if let Some(prev) = self.view_history.pop() {
            self.view = prev;
        } else if self.view != ActiveView::Home {
            self.view = ActiveView::Home;
        }
    }

    fn poll_background(&mut self) {
        // Host: drain client-reported history events.
        if self.share_running && self.last_host_poll_at.elapsed().as_millis() >= 1200 {
            self.last_host_poll_at = std::time::Instant::now();
            let incoming = android_server::drain_history_events();
            if !incoming.is_empty() {
                for ev in incoming {
                    let pair = format!("{} → {}", ev.peer_name, self.own_name);
                    self.history.insert(
                        0,
                        HistoryEntry {
                            action: ev.action,
                            file_name: ev.file_name,
                            peer_name: pair,
                            size: ev.size,
                            detail: ev.detail,
                            ts_secs: ev.ts_secs,
                        },
                    );
                }
                self.history.truncate(MAX_HISTORY_ITEMS);
                save_history(&self.history);
            }
        }

        // Client: heartbeat ping every 2s to detect host stopping server.
        if let Some(client) = self.client.clone() {
            if !self.ping_inflight && self.last_ping_at.elapsed().as_millis() >= 2000 {
                self.last_ping_at = std::time::Instant::now();
                self.ping_inflight = true;
                let tx = self.tx.clone();
                self.rt.spawn(async move {
                    match client.ping().await {
                        Ok(sid) => {
                            let _ = tx.send(AppMsg::PingOk(sid));
                        }
                        Err(err) => {
                            let _ = tx.send(AppMsg::PingFailed(err == "UNAUTHORIZED"));
                        }
                    }
                });
            }
        }
    }

    fn is_explorer_connected(&self) -> bool {
        self.view == ActiveView::Browse
            && self.client.is_some()
            && ((!self.connected_name.is_empty() && !self.entries.is_empty()) || !self.busy)
    }

    fn force_disconnected(&mut self, reason: &str) {
        self.cancel_active_transfer();
        self.client = None;
        self.stream_token.clear();
        self.session_id = None;
        self.ping_inflight = false;
        self.ping_fail_count = 0;
        self.connected_name.clear();
        self.connected_platform.clear();
        self.current_path.clear();
        self.entries.clear();
        self.filter_query.clear();
        self.action_entry = None;
        self.pending_delete = None;
        self.move_system_choice = None;
        self.folder_picker = None;
        self.local_picker = None;
        self.image_viewer = None;
        self.show_tips = false;
        self.view = ActiveView::Browse;
        self.busy = false;
        self.error_banner = Some(reason.to_string());
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::ConnectedSecure {
                    gen,
                    client,
                    entries,
                    session_id,
                    stream_token,
                    peer_name,
                    peer_platform,
                } => {
                    if gen != self.connect_gen {
                        continue;
                    }
                    self.busy = false;
                    self.connect_status.clear();
                    self.error_banner = None;
                    let badge = client.security_badge();
                    self.status_note = Some(format!("Connected ({badge})"));
                    self.client = Some(client);
                    self.current_path.clear();
                    self.entries = entries;
                    if !session_id.is_empty() {
                        self.session_id = Some(session_id);
                    }
                    if !stream_token.is_empty() {
                        self.stream_token = stream_token;
                    }
                    if let Some(n) = peer_name {
                        self.connected_name = n;
                    }
                    if let Some(p) = peer_platform {
                        self.connected_platform = p;
                    }
                }
                AppMsg::ConnectStatus { gen, note } => {
                    if gen == self.connect_gen && self.busy {
                        self.connect_status = note.clone();
                        self.status_note = Some(note);
                    }
                }
                AppMsg::CapabilitiesReady(caps) => {
                    let should_scan = caps.ble_available
                        && !self.ble_scanning
                        && !self.busy
                        && ((self.view == ActiveView::Browse && self.client.is_none() && !self.manual_mode)
                            || (self.view == ActiveView::Share && !(self.share_running && android_server::is_client_connected())));
                    self.platform_caps = caps;
                    if should_scan {
                        self.start_ble_scan(false);
                    }
                }
                AppMsg::BlePeersReady(peers) => {
                    self.ble_scanning = false;
                    let now = std::time::Instant::now();
                    self.ble_last_scan_finished = Some(now);
                    let mut by_addr: std::collections::HashMap<String, BleDiscoveredPeer> = self
                        .ble_peers
                        .drain(..)
                        .map(|p| (p.address.clone(), p))
                        .collect();
                    for p in peers {
                        self.ble_peer_seen_at.insert(p.address.clone(), now);
                        by_addr.insert(p.address.clone(), p);
                    }
                    let ttl = std::time::Duration::from_secs(12);
                    self.ble_peer_seen_at
                        .retain(|_, seen| now.duration_since(*seen) <= ttl);
                    let mut merged: Vec<BleDiscoveredPeer> = by_addr
                        .into_iter()
                        .filter(|(addr, _)| self.ble_peer_seen_at.contains_key(addr))
                        .map(|(_, p)| p)
                        .collect();
                    merged.sort_by(|a, b| b.rssi.cmp(&a.rssi).then_with(|| a.name.cmp(&b.name)));
                    self.ble_peers = merged;
                    if !self.ble_peers.is_empty() {
                        self.status_note = Some(format!(
                            "Found {} nearby BLE device(s).",
                            self.ble_peers.len()
                        ));
                    } else if self
                        .status_note
                        .as_deref()
                        .is_some_and(|s| s.contains("BLE"))
                    {
                        self.status_note = None;
                    }
                }
                AppMsg::BleHostStatus { gen, result } => {
                    if gen == self.share_ble_gen.load(Ordering::Acquire) && self.share_running {
                        match result {
                            Ok(()) => {
                                self.ble_host_active = true;
                                self.ble_host_error = None;
                            }
                            Err(e) => {
                                self.ble_host_active = false;
                                self.ble_host_error = Some(e);
                            }
                        }
                    }
                }
                AppMsg::TempHotspotSsid(ssid) => {
                    if !ssid.is_empty() {
                        self.temp_hotspot_ssid = Some(ssid);
                    }
                }
                AppMsg::DirectoryLoaded { path, entries } => {
                    if self.client.is_some() {
                        self.busy = false;
                        self.error_banner = None;
                        self.current_path = path;
                        self.entries = entries;
                    }
                }
                AppMsg::StreamTokenReady(tok) => {
                    if self.client.is_some() {
                        self.stream_token = tok;
                    }
                }
                AppMsg::StreamUrlReady { name, size, rel_path, url } => {
                    self.open_stream_media(name, size, rel_path, url);
                }
                AppMsg::ImageLoaded { url, result } => {
                    if let Some(ref mut iv) = self.image_viewer {
                        if iv.url == url {
                            iv.loading = false;
                            match result {
                                Ok((img, dims)) => {
                                    iv.pending_image = Some(img);
                                    iv.dims = Some(dims);
                                    iv.error = None;
                                }
                                Err(e) => {
                                    iv.error = Some(e);
                                }
                            }
                        }
                    }
                }
                AppMsg::PingOk(sid) => {
                    if self.client.is_some() {
                        self.ping_inflight = false;
                        self.ping_fail_count = 0;
                        if let Some(ref expected) = self.session_id {
                            if !sid.is_empty() && sid != *expected {
                                self.force_disconnected("Disconnected — host restarted the server.");
                            }
                        } else if !sid.is_empty() {
                            self.session_id = Some(sid);
                        }
                    }
                }
                AppMsg::PingFailed(unauthorized) => {
                    self.ping_inflight = false;
                    if self.client.is_some() {
                        self.ping_fail_count = self.ping_fail_count.saturating_add(1);
                        if unauthorized || self.ping_fail_count >= 2 {
                            self.force_disconnected("Disconnected — host stopped the server.");
                        }
                    }
                }
                AppMsg::ConnectFailed { gen, err } => {
                    if gen != self.connect_gen {
                        continue;
                    }
                    self.busy = false;
                    self.connect_status.clear();
                    self.client = None;
                    self.stream_token.clear();
                    self.session_id = None;
                    self.ping_inflight = false;
                    self.ping_fail_count = 0;
                    self.connected_name.clear();
                    self.connected_platform.clear();
                    let failed_addr = self.ble_connecting_addr.take();
                    if let Some(clean_err) = err.strip_prefix("UNREACHABLE: ") {
                        if let Some(addr) = failed_addr {
                            self.ble_peers.retain(|p| p.address != addr);
                            self.ble_peer_seen_at.remove(&addr);
                        }
                        self.error_banner = Some(clean_err.to_string());
                    } else {
                        self.error_banner = Some(err);
                    }
                }
                AppMsg::OpError(err) => {
                    self.busy = false;
                    self.clear_progress_ui();
                    if err != "Cancelled" {
                        self.error_banner = Some(err);
                    } else {
                        self.status_note = Some("Cancelled.".to_string());
                    }
                }
                AppMsg::DownloadFinished { name, size, path, dest_label } => {
                    self.clear_progress_ui();
                    let detail = format!("Saved to {dest_label}");
                    self.record_history("download", name.clone(), size, detail);
                    self.status_note = Some(format!("Downloaded '{name}' to {}", path.display()));
                }
                AppMsg::LocalMoveFinished { name, size, dest_path, dest_label, remote_del_err } => {
                    self.clear_progress_ui();
                    let host_lbl = if self.connected_name.is_empty() {
                        "Host"
                    } else {
                        self.connected_name.as_str()
                    };
                    let detail = format!("{} → {} ({})", host_lbl, self.own_name, dest_label);
                    self.record_history("move", name.clone(), size, detail);
                    if let Some(del_err) = remote_del_err {
                        self.error_banner = Some(format!(
                            "Saved to {}, but could not delete original on host: {del_err}",
                            dest_path.display()
                        ));
                    } else {
                        self.status_note = Some(format!("Moved '{name}' to {}", dest_path.display()));
                        self.refresh_dir(self.current_path.clone());
                    }
                }
                AppMsg::UploadBatchFinished(items) => {
                    self.clear_progress_ui();
                    let dest = if self.current_path.is_empty() {
                        "/".to_string()
                    } else {
                        format!("/{}", self.current_path)
                    };
                    let count = items.len();
                    for (name, size) in items {
                        self.record_history("upload", name, size, format!("Uploaded to {dest}"));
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
                AppMsg::MoveCopyFinished { mode, name, size, dest_dir } => {
                    self.busy = false;
                    self.folder_picker = None;
                    let target = if dest_dir.is_empty() {
                        "/".to_string()
                    } else {
                        format!("/{dest_dir}")
                    };
                    let host_lbl = if self.connected_name.is_empty() {
                        "Host".to_string()
                    } else {
                        self.connected_name.clone()
                    };
                    let (verb, act, detail) = if mode == MoveCopyMode::Move {
                        ("Moved", "move", format!("On {host_lbl}: {target}"))
                    } else {
                        ("Copied", "copy", format!("On {host_lbl}: {target}"))
                    };
                    self.record_history(act, name.clone(), size, detail);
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

    #[allow(dead_code)]
    fn connect(&mut self, host_override: Option<(String, u16, String, String)>) {
        self.connect_with_fp(host_override, String::new());
    }

    fn cancel_connecting(&mut self) {
        self.connect_gen = self.connect_gen.wrapping_add(1);
        self.busy = false;
        self.connect_status.clear();
        self.ble_connecting_addr = None;
        set_ble_scan_paused(false);
        self.status_note = Some("Connection cancelled.".to_string());
    }

    fn connect_with_fp(
        &mut self,
        host_override: Option<(String, u16, String, String)>,
        expected_tls_fp: String,
    ) {
        let (host, port, label, platform) = if let Some((h, p, n, plat)) = host_override {
            self.host_input = h.clone();
            self.port_input = p.to_string();
            (h, p, n, plat)
        } else {
            let p = self.port_input.trim().parse::<u16>().unwrap_or(DEFAULT_PORT);
            let lbl = if self.connected_name.is_empty() {
                "Remote Device".to_string()
            } else {
                self.connected_name.clone()
            };
            (self.host_input.trim().to_string(), p, lbl, self.connected_platform.clone())
        };

        if host.is_empty() {
            self.error_banner = Some("Select a discovered device or enter its IP address.".into());
            return;
        }

        self.connect_gen = self.connect_gen.wrapping_add(1);
        let my_gen = self.connect_gen;
        self.error_banner = None;
        self.connect_status = "Connecting securely…".to_string();
        self.status_note = Some("Negotiating secure X25519 + TLS 1.3 session…".to_string());
        self.busy = true;
        self.ble_connecting_addr = None;
        self.client = None;
        self.session_id = None;
        self.stream_token.clear();
        self.ping_inflight = false;
        self.ping_fail_count = 0;
        self.last_ping_at = std::time::Instant::now();
        self.connected_name = label;
        self.connected_platform = platform;

        let tx = self.tx.clone();
        let own_name = self.own_name.clone();
        self.rt.spawn(async move {
            match ApiClient::connect_secure(&host, port, &own_name, &expected_tls_fp).await {
                Ok((client, peer_name, peer_platform)) => match client.list_files("").await {
                    Ok(entries) => {
                        let sid = client.ping().await.unwrap_or_default();
                        let tok = client.get_stream_token().await.unwrap_or_default();
                        let _ = tx.send(AppMsg::ConnectedSecure {
                            gen: my_gen,
                            client,
                            entries,
                            session_id: sid,
                            stream_token: tok,
                            peer_name,
                            peer_platform,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                    }
                },
                Err(e) => {
                    let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                }
            }
        });
    }

    fn start_ble_scan(&mut self, manual: bool) {
        if self.ble_scanning || self.busy {
            return;
        }
        self.ble_scanning = true;
        if manual {
            self.status_note = Some("Scanning nearby BLE advertisements (no passwords broadcast)…".into());
        }
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("xshare-ble-scan".into())
            .spawn(move || {
                let peers = scan_ble_peers(4);
                let _ = tx.send(AppMsg::BlePeersReady(peers));
            })
            .ok();
    }

    fn connect_via_ble(&mut self, peer: BleDiscoveredPeer) {
        set_ble_scan_paused(true);
        self.connect_gen = self.connect_gen.wrapping_add(1);
        let my_gen = self.connect_gen;
        self.error_banner = None;
        self.connect_status = "Handshaking over BLE…".to_string();
        self.status_note = Some(format!(
            "Negotiating encrypted BLE handshake with '{}'…",
            peer.name
        ));
        self.busy = true;
        self.ble_connecting_addr = Some(peer.address.clone());
        self.client = None;
        self.session_id = None;
        self.stream_token.clear();
        self.connected_name = peer.name.clone();
        self.connected_platform = "android".to_string();

        let tx = self.tx.clone();
        let own_name = self.own_name.clone();
        let rt_handle = self.rt.handle().clone();
        std::thread::Builder::new()
            .name("xshare-ble-connect".into())
            .spawn(move || {
                let session_id = generate_session_id();
                let kx = match EphemeralKeyExchange::generate() {
                    Ok(k) => k,
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                        return;
                    }
                };
                let init = HandshakeInit {
                    session_id: session_id.clone(),
                    client_name: own_name.clone(),
                    platform: std::env::consts::OS.to_string(),
                    client_pub_x25519_hex: kx.public_hex.clone(),
                    protocol: PROTOCOL_VERSION,
                };
                let init_json = match serde_json::to_string(&init) {
                    Ok(j) => j,
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed {
                            gen: my_gen,
                            err: format!("Handshake encode failed: {e}"),
                        });
                        return;
                    }
                };
                let ack_json = match ble_exchange_encrypted_credentials(&peer.address, &init_json) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                        return;
                    }
                };
                let ack: HandshakeAck = match serde_json::from_str(&ack_json) {
                    Ok(a) => a,
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed {
                            gen: my_gen,
                            err: format!("Invalid BLE handshake reply: {e}"),
                        });
                        return;
                    }
                };
                let (aead_key, _) = match kx.derive_keys(&ack.server_pub_x25519_hex, &session_id) {
                    Ok(pair) => pair,
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                        return;
                    }
                };
                let creds = match open_credentials(&aead_key, &session_id, &ack.encrypted_session) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                        return;
                    }
                };
                if !creds.ssid.trim().is_empty() {
                    let _ = tx.send(AppMsg::ConnectStatus {
                        gen: my_gen,
                        note: "Joining Wi-Fi Direct…".to_string(),
                    });
                    if let Err(e) = connect_to_hotspot_wifi(&creds.ssid, &creds.password) {
                        let _ = tx.send(AppMsg::ConnectFailed {
                            gen: my_gen,
                            err: format!(
                                "Received Wi-Fi Direct credentials, but Windows Wi-Fi join failed: {e}"
                            ),
                        });
                        return;
                    }
                    let _ = tx.send(AppMsg::TempHotspotSsid(creds.ssid.clone()));
                }
                if creds.host_ip.trim().is_empty() {
                    let _ = tx.send(AppMsg::ConnectFailed {
                        gen: my_gen,
                        err: "Peer did not provide a reachable Wi-Fi Direct IP.".into(),
                    });
                    return;
                }
                let _ = tx.send(AppMsg::ConnectStatus {
                    gen: my_gen,
                    note: "Connecting securely…".to_string(),
                });
                let host_ip = creds.host_ip;
                let port = if creds.port == 0 { DEFAULT_PORT } else { creds.port };
                let tls_fp = creds.tls_fp;
                rt_handle.spawn(async move {
                    match ApiClient::wait_for_host_and_connect_secure(
                        &host_ip, port, &own_name, &tls_fp, 24,
                    )
                    .await
                    {
                        Ok((client, peer_name, peer_platform)) => match client.list_files("").await {
                            Ok(entries) => {
                                let sid = client.ping().await.unwrap_or_default();
                                let tok = client.get_stream_token().await.unwrap_or_default();
                                let _ = tx.send(AppMsg::ConnectedSecure {
                                    gen: my_gen,
                                    client,
                                    entries,
                                    session_id: sid,
                                    stream_token: tok,
                                    peer_name,
                                    peer_platform,
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                            }
                        },
                        Err(e) => {
                            let _ = tx.send(AppMsg::ConnectFailed { gen: my_gen, err: e });
                        }
                    }
                });
            })
            .ok();
    }

    fn disconnect(&mut self) {
        self.cancel_active_transfer();
        if let Some(client) = self.client.take() {
            self.rt.spawn(async move {
                client.disconnect().await;
            });
        }
        if let Some(ssid) = self.temp_hotspot_ssid.take() {
            std::thread::spawn(move || {
                remove_temp_hotspot_profile(&ssid);
            });
        }
        self.stream_token.clear();
        self.session_id = None;
        self.ping_inflight = false;
        self.ping_fail_count = 0;
        self.connected_name.clear();
        self.connected_platform.clear();
        self.current_path.clear();
        self.entries.clear();
        self.filter_query.clear();
        self.action_entry = None;
        self.pending_delete = None;
        self.move_system_choice = None;
        self.folder_picker = None;
        self.local_picker = None;
        self.image_viewer = None;
        self.show_tips = false;
        self.view = ActiveView::Browse;
        self.error_banner = None;
        self.status_note = Some("Disconnected.".to_string());
    }

    fn cancel_active_transfer(&mut self) {
        if let Some(ref flag) = self.active_cancel {
            flag.store(true, Ordering::Relaxed);
        }
        // Dismiss popup immediately so manual cross (X) never sticks waiting for I/O timeout.
        self.clear_progress_ui();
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

    fn open_stream_media(&mut self, name: String, size: u64, rel_path: String, url: String) {
        self.record_history("live", name.clone(), size, rel_path);
        match classify_media_kind(&name) {
            MediaKind::Image => {
                self.status_note = Some(format!("Viewing in X-Share: {name}"));
                self.image_viewer = Some(ImageViewerState {
                    name,
                    url: url.clone(),
                    size,
                    loading: true,
                    error: None,
                    pending_image: None,
                    texture: None,
                    dims: None,
                    zoom: 1.0,
                    pan: Vec2::ZERO,
                    fullscreen: false,
                });
                let tx = self.tx.clone();
                self.rt.spawn(async move {
                    let fetch_res: Result<Vec<u8>, String> = async {
                        let http = reqwest::Client::builder()
                            .connect_timeout(std::time::Duration::from_secs(6))
                            .timeout(std::time::Duration::from_secs(20))
                            .build()
                            .map_err(|e| format!("HTTP init failed: {e}"))?;
                        let resp = http
                            .get(&url)
                            .send()
                            .await
                            .map_err(|e| format!("Could not fetch image: {e}"))?;
                        if !resp.status().is_success() {
                            return Err(format!("Server returned HTTP {}", resp.status().as_u16()));
                        }
                        if let Some(len) = resp.content_length() {
                            if len > 40 * 1024 * 1024 {
                                return Err("Image is larger than 40 MB inline limit. Use Open Externally.".to_string());
                            }
                        }
                        let bytes = resp
                            .bytes()
                            .await
                            .map_err(|e| format!("Failed reading image bytes: {e}"))?;
                        if bytes.len() > 40 * 1024 * 1024 {
                            return Err("Image is larger than 40 MB inline limit. Use Open Externally.".to_string());
                        }
                        Ok(bytes.to_vec())
                    }
                    .await;
                    let decoded = match fetch_res {
                        Ok(bytes) => tokio::task::spawn_blocking(move || {
                            let img = image::load_from_memory(&bytes)
                                .map_err(|e| format!("Unsupported or invalid image: {e}"))?;
                            let orig = [img.width(), img.height()];
                            let display_img = if img.width().max(img.height()) > 3072 {
                                img.thumbnail(3072, 3072)
                            } else {
                                img
                            };
                            let rgba = display_img.to_rgba8();
                            let w = rgba.width() as usize;
                            let h = rgba.height() as usize;
                            let color_img = egui::ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw());
                            Ok((color_img, orig))
                        })
                        .await
                        .unwrap_or_else(|e| Err(format!("Image decode task failed: {e}"))),
                        Err(e) => Err(e),
                    };
                    let _ = tx.send(AppMsg::ImageLoaded { url, result: decoded });
                });
            }
            kind @ (MediaKind::Video | MediaKind::Audio) => {
                self.status_note = Some(format!("Playing in X-Share Player: {name}"));
                std::thread::spawn(move || {
                    spawn_player_window(kind, &name, &url);
                });
            }
            MediaKind::External => {
                self.status_note = Some(format!("Opened in default app: {name}"));
                std::thread::spawn(move || {
                    let _ = open::that(&url);
                });
            }
        }
    }

    fn start_direct_stream(&mut self, entry: FileEntry) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.error_banner = None;
        if !self.stream_token.is_empty() {
            match client.build_stream_url(&entry.path, &self.stream_token) {
                Ok(url) => {
                    self.open_stream_media(entry.name, entry.size, entry.path, url);
                }
                Err(e) => self.error_banner = Some(e),
            }
            return;
        }
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            match client.get_stream_token().await {
                Ok(tok) => {
                    let _ = tx.send(AppMsg::StreamTokenReady(tok.clone()));
                    match client.build_stream_url(&entry.path, &tok) {
                        Ok(url) => {
                            let _ = tx.send(AppMsg::StreamUrlReady {
                                name: entry.name,
                                size: entry.size,
                                rel_path: entry.path,
                                url,
                            });
                        }
                        Err(e) => {
                            let _ = tx.send(AppMsg::OpError(e));
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn start_download(&mut self, entry: FileEntry) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.cancel_active_transfer();
        let dest_dir = PathBuf::from(self.settings.download_dir.trim());
        let dest_dir = if dest_dir.as_os_str().is_empty() {
            default_download_dir()
        } else {
            dest_dir
        };
        let dest_label = folder_display_name(&dest_dir);
        let cancel = Arc::new(AtomicBool::new(false));
        let my_gen = self.progress_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.active_cancel = Some(cancel.clone());
        let progress = self.progress.clone();
        let gen_slot = self.progress_gen.clone();
        let tx = self.tx.clone();
        self.error_banner = None;
        self.rt.spawn(async move {
            match client
                .download_file(
                    &entry,
                    &dest_dir,
                    false,
                    &dest_label,
                    1,
                    1,
                    cancel,
                    progress,
                    gen_slot,
                    my_gen,
                )
                .await
            {
                Ok(path) => {
                    let _ = tx.send(AppMsg::DownloadFinished {
                        name: entry.name,
                        size: entry.size,
                        path,
                        dest_label,
                    });
                }
                Err(e) => {
                    let _ = tx.send(AppMsg::OpError(e));
                }
            }
        });
    }

    fn open_local_move_picker(&mut self, item: FileEntry) {
        let start = PathBuf::from(self.settings.download_dir.trim());
        let dir = if start.is_dir() {
            start
        } else {
            dirs::download_dir()
                .or_else(dirs::home_dir)
                .unwrap_or_else(|| PathBuf::from("."))
        };
        let subfolders = list_local_subfolders(&dir);
        self.local_picker = Some(LocalMovePickerState { item, dir, subfolders });
    }

    fn start_move_to_local(&mut self, item: FileEntry, dest_dir: PathBuf) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.cancel_active_transfer();
        let dest_label = folder_display_name(&dest_dir);
        let cancel = Arc::new(AtomicBool::new(false));
        let my_gen = self.progress_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.active_cancel = Some(cancel.clone());
        let progress = self.progress.clone();
        let gen_slot = self.progress_gen.clone();
        let tx = self.tx.clone();
        self.error_banner = None;
        self.rt.spawn(async move {
            if !item.is_dir {
                match client
                    .download_file(
                        &item,
                        &dest_dir,
                        true,
                        &dest_label,
                        1,
                        1,
                        cancel.clone(),
                        progress,
                        gen_slot,
                        my_gen,
                    )
                    .await
                {
                    Ok(saved) => {
                        let del_err = client.delete_entry(&item.path).await.err();
                        let _ = tx.send(AppMsg::LocalMoveFinished {
                            name: item.name,
                            size: item.size,
                            dest_path: saved,
                            dest_label,
                            remote_del_err: del_err,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::OpError(e));
                    }
                }
                return;
            }

            // Recursive folder move: collect files & dirs first, download all, then remove remote bottom-up.
            let mut files_to_move: Vec<(FileEntry, PathBuf)> = Vec::new();
            let mut dirs_to_remove: Vec<String> = vec![item.path.clone()];
            let root_local = dest_dir.join(&item.name);
            let mut stack = vec![(item.path.clone(), root_local.clone())];
            while let Some((remote_p, local_p)) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(AppMsg::OpError("Cancelled".to_string()));
                    return;
                }
                if let Err(e) = tokio::fs::create_dir_all(&local_p).await {
                    let _ = tx.send(AppMsg::OpError(format!("Cannot create local folder: {e}")));
                    return;
                }
                match client.list_files(&remote_p).await {
                    Ok(children) => {
                        for child in children {
                            if child.is_dir {
                                dirs_to_remove.push(child.path.clone());
                                stack.push((child.path, local_p.join(&child.name)));
                            } else {
                                files_to_move.push((child, local_p.clone()));
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::OpError(e));
                        return;
                    }
                }
            }

            let total_files = files_to_move.len().max(1);
            let mut total_size = 0u64;
            for (idx, (fe, target_parent)) in files_to_move.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(AppMsg::OpError("Cancelled".to_string()));
                    return;
                }
                total_size = total_size.saturating_add(fe.size);
                match client
                    .download_file(
                        &fe,
                        &target_parent,
                        true,
                        &dest_label,
                        idx + 1,
                        total_files,
                        cancel.clone(),
                        progress.clone(),
                        gen_slot.clone(),
                        my_gen,
                    )
                    .await
                {
                    Ok(_) => {
                        if let Err(e) = client.delete_entry(&fe.path).await {
                            let _ = tx.send(AppMsg::LocalMoveFinished {
                                name: item.name,
                                size: total_size,
                                dest_path: root_local,
                                dest_label,
                                remote_del_err: Some(e),
                            });
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(AppMsg::OpError(e));
                        return;
                    }
                }
            }
            let mut del_err = None;
            for d in dirs_to_remove.into_iter().rev() {
                if let Err(e) = client.delete_entry(&d).await {
                    del_err = Some(e);
                    break;
                }
            }
            let _ = tx.send(AppMsg::LocalMoveFinished {
                name: item.name,
                size: total_size,
                dest_path: root_local,
                dest_label,
                remote_del_err: del_err,
            });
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
        let my_gen = self.progress_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.active_cancel = Some(cancel.clone());
        let progress = self.progress.clone();
        let gen_slot = self.progress_gen.clone();
        let target_dir = self.current_path.clone();
        let tx = self.tx.clone();
        let total_files = paths.len();
        self.error_banner = None;
        self.rt.spawn(async move {
            let mut uploaded: Vec<(String, u64)> = Vec::new();
            for (idx, p) in paths.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(AppMsg::OpError("Cancelled".to_string()));
                    return;
                }
                if !p.is_file() {
                    continue;
                }
                match client
                    .upload_file(
                        &target_dir,
                        &p,
                        idx + 1,
                        total_files,
                        cancel.clone(),
                        progress.clone(),
                        gen_slot.clone(),
                        my_gen,
                    )
                    .await
                {
                    Ok(entry) => uploaded.push((entry.name, entry.size)),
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
                        size: if fp.item.is_dir { 0 } else { fp.item.size },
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

    fn start_share_server(&mut self) {
        self.share_error = None;
        let port = self.share_port.trim().parse::<u16>().unwrap_or(DEFAULT_PORT);

        match android_server::start_server(self.share_root.trim().to_string(), String::new(), port) {
            Ok(()) => {
                self.share_running = true;
                self.share_port = port.to_string();
                self.share_ip = detect_local_ipv4()
                    .map(|i| i.to_string())
                    .unwrap_or_default();
                let ble_gen = self.share_ble_gen.fetch_add(1, Ordering::AcqRel) + 1;
                let gen_ref = Arc::clone(&self.share_ble_gen);
                let host_ip = self.share_ip.clone();
                let tx = self.tx.clone();
                self.ble_host_active = false;
                self.ble_host_error = None;
                std::thread::Builder::new()
                    .name("xshare-win-ble-host-start".into())
                    .spawn(move || {
                        let res = start_ble_host_advertising(host_ip, port);
                        if res.is_ok() && gen_ref.load(Ordering::Acquire) != ble_gen {
                            stop_ble_host_advertising();
                            return;
                        }
                        let _ = tx.send(AppMsg::BleHostStatus { gen: ble_gen, result: res });
                    })
                    .ok();
                self.status_note = Some("X-Share server started.".to_string());
            }
            Err(e) => {
                self.share_error = Some(e.to_string());
            }
        }
    }

    fn stop_share_server(&mut self) {
        self.share_ble_gen.fetch_add(1, Ordering::AcqRel);
        self.ble_host_active = false;
        self.ble_host_error = None;
        stop_ble_host_advertising();
        android_server::stop_server();
        self.share_running = false;
        self.status_note = Some("Server stopped.".to_string());
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        ui.horizontal(|ui| {
            let menu_btn = egui::Button::new(RichText::new("☰").size(16.0).strong())
                .fill(surface_bg(dark))
                .stroke(Stroke::new(1.0_f32, card_border(dark)))
                .corner_radius(egui::CornerRadius::same(10))
                .min_size(Vec2::new(36.0, 34.0));
            if ui.add(menu_btn).on_hover_text("Menu").clicked() {
                self.menu_open = !self.menu_open;
            }
            ui.add_space(6.0);
            if ui
                .add(
                    egui::Label::new(RichText::new("X-Share").size(19.0).strong())
                        .sense(egui::Sense::click()),
                )
                .clicked()
            {
                self.navigate_to(ActiveView::Home);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.view == ActiveView::Home {
                    let tips_fg = if self.show_tips { Color32::from_rgb(2, 132, 199) } else { muted_text(dark) };
                    let tips_bg = if self.show_tips {
                        Color32::from_rgba_unmultiplied(2, 132, 199, if dark { 52 } else { 28 })
                    } else {
                        Color32::TRANSPARENT
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Tips").size(12.5).strong().color(tips_fg))
                                .fill(tips_bg)
                                .stroke(Stroke::NONE)
                                .corner_radius(egui::CornerRadius::same(99))
                                .min_size(Vec2::new(68.0, 28.0)),
                        )
                        .clicked()
                    {
                        self.show_tips = !self.show_tips;
                    }
                    ui.add_space(6.0);
                }
                if self.share_running {
                    let connected = android_server::is_client_connected();
                    let emerald = Color32::from_rgb(16, 185, 129);
                    let pill_bg = if dark {
                        Color32::from_rgba_unmultiplied(16, 185, 129, 34)
                    } else {
                        Color32::from_rgb(236, 253, 245)
                    };
                    egui::Frame::new()
                        .fill(pill_bg)
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(16, 185, 129, 100)))
                        .corner_radius(egui::CornerRadius::same(99))
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                paint_status_dot(ui, emerald, true);
                                ui.label(
                                    RichText::new(if connected {
                                        "Sharing (Connected)"
                                    } else {
                                        "Sharing"
                                    })
                                    .size(12.0)
                                    .color(emerald)
                                    .strong(),
                                );
                            });
                        });
                }
            });
        });
    }

    fn render_section_tips(&self, ui: &mut egui::Ui) {
        if !self.show_tips {
            return;
        }
        let dark = ui.visuals().dark_mode;
        let (title, bullets): (&str, &[&str]) = match self.view {
            ActiveView::Home => (
                "Home Tips",
                &[
                    "Stream Device: browse, live stream, download, move, or upload files from a nearby phone or PC.",
                    "Share Device: share a local folder offline so nearby devices discover this PC on the radar.",
                ],
            ),
            ActiveView::Browse => (
                "Stream Device Tips",
                &[
                    "Click any device orb inside the radar to connect automatically — no PIN needed.",
                    "Zero Wi-Fi passwords are ever broadcast over BLE; credentials exchange inside an encrypted X25519 handshake.",
                    "Android hosts must open Share Device with Bluetooth & Location ON to appear before joining Wi-Fi.",
                ],
            ),
            ActiveView::Share => (
                "Share Device Tips",
                &[
                    "Nearby devices appear inside the radar as soon as you open Share Device.",
                    "Click Start Server to let Android or another PC browse your chosen folder; connect both devices to Wi-Fi or hotspot for transfers.",
                    "Connection address hides automatically once a peer connects. Windows BLE advertising requires a Bluetooth adapter supporting peripheral mode.",
                ],
            ),
            ActiveView::History => (
                "History Tips",
                &[
                    "Logs Live streams, Downloads (with destination folder), Moves, and Uploads across both devices.",
                    "Use the filter chips to narrow results or click Clear History to reset.",
                ],
            ),
            ActiveView::Settings => (
                "Settings Tips",
                &[
                    "Downloaded files from Stream Device are saved automatically inside the selected Download Folder.",
                ],
            ),
            ActiveView::Privacy => (
                "Privacy & Policy Tips",
                &[
                    "X-Share collects zero personal data, analytics, or telemetry — all transfers stay directly on your local network.",
                ],
            ),
        };
        let cyan = Color32::from_rgb(2, 132, 199);
        egui::Frame::new()
            .fill(surface_bg(dark))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(2, 132, 199, 95)))
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.label(RichText::new(format!("ⓘ  {title}")).size(13.0).strong().color(cyan));
                ui.add_space(4.0);
                for b in bullets {
                    ui.label(RichText::new(format!("• {b}")).size(12.0).color(muted_text(dark)));
                }
            });
        ui.add_space(6.0);
    }

    fn render_menu_drawer(&mut self, ctx: &egui::Context) {
        if !self.menu_open {
            return;
        }
        let dark = ctx.style().visuals.dark_mode;
        let drawer_frame = egui::Frame::new()
            .fill(surface_bg(dark))
            .stroke(Stroke::new(1.0_f32, card_border(dark)))
            .inner_margin(egui::Margin::symmetric(14, 14));

        egui::SidePanel::left("xshare_menu")
            .resizable(false)
            .exact_width(248.0)
            .frame(drawer_frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    render_brand_logo(ui, self.logo_tex.as_ref(), 34.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new("X-Share").size(16.0).strong());
                        ui.label(RichText::new("Offline Explorer • v27.01.0").size(11.0).color(muted_text(dark)));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if close_x_button(ui, "drawer_close_x", "Close menu").clicked() {
                            self.menu_open = false;
                        }
                    });
                });
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(10.0);

                let nav_items: [(ActiveView, String, Color32); 5] = [
                    (ActiveView::Home, "Home".to_string(), Color32::from_rgb(37, 99, 235)),
                    (ActiveView::Browse, "Stream Device".to_string(), Color32::from_rgb(6, 182, 212)),
                    (ActiveView::Share, "Share Device".to_string(), Color32::from_rgb(16, 185, 129)),
                    (
                        ActiveView::History,
                        format!("History ({})", self.history.len()),
                        Color32::from_rgb(139, 92, 246),
                    ),
                    (ActiveView::Settings, "Settings".to_string(), Color32::from_rgb(100, 116, 139)),
                ];

                for (target, label, accent) in nav_items {
                    let active = self.view == target;
                    let fill = if active {
                        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), if dark { 46 } else { 26 })
                    } else {
                        Color32::TRANSPARENT
                    };
                    let fg = if active {
                        accent
                    } else if dark {
                        Color32::from_rgb(226, 232, 240)
                    } else {
                        Color32::from_rgb(51, 65, 85)
                    };
                    let btn = egui::Button::new(RichText::new(label).color(fg).strong())
                        .fill(fill)
                        .stroke(Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(10))
                        .min_size(Vec2::new(ui.available_width(), 36.0));
                    if ui.add(btn).clicked() {
                        self.navigate_to(target);
                        self.menu_open = false;
                    }
                    ui.add_space(2.0);
                }

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(10.0);

                // Theme switcher inside the 3-bar menu (System / Light / Dark)
                ui.label(RichText::new("THEME").size(10.5).strong().color(muted_text(dark)));
                ui.add_space(4.0);
                let seg_w = ((ui.available_width() - 12.0) / 3.0).max(52.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (mode, label) in [
                        (ThemeMode::System, "System"),
                        (ThemeMode::Light, "Light"),
                        (ThemeMode::Dark, "Dark"),
                    ] {
                        let active = self.settings.theme == mode;
                        let fill = if active {
                            Color32::from_rgb(37, 99, 235)
                        } else if dark {
                            Color32::from_rgb(30, 41, 59)
                        } else {
                            Color32::from_rgb(241, 245, 249)
                        };
                        let fg = if active {
                            Color32::WHITE
                        } else if dark {
                            Color32::from_rgb(226, 232, 240)
                        } else {
                            Color32::from_rgb(51, 65, 85)
                        };
                        let btn = egui::Button::new(RichText::new(label).size(12.0).color(fg).strong())
                            .fill(fill)
                            .stroke(Stroke::new(
                                1.0_f32,
                                if active {
                                    Color32::from_rgb(37, 99, 235)
                                } else {
                                    card_border(dark)
                                },
                            ))
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(Vec2::new(seg_w, 30.0));
                        if ui.add(btn).clicked() {
                            self.settings.theme = mode;
                            save_settings(&self.settings);
                            let next_dark = resolve_dark_mode(ctx, mode);
                            apply_modern_theme(ctx, next_dark);
                            self.applied_dark = Some(next_dark);
                        }
                    }
                });

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);

                let priv_active = self.view == ActiveView::Privacy;
                let priv_btn = egui::Button::new(
                    RichText::new("Privacy & Policy")
                        .color(if priv_active {
                            Color32::from_rgb(16, 185, 129)
                        } else if dark {
                            Color32::from_rgb(226, 232, 240)
                        } else {
                            Color32::from_rgb(51, 65, 85)
                        })
                        .strong(),
                )
                .fill(if priv_active {
                    Color32::from_rgba_unmultiplied(16, 185, 129, if dark { 42 } else { 26 })
                } else {
                    Color32::TRANSPARENT
                })
                .stroke(Stroke::NONE)
                .corner_radius(egui::CornerRadius::same(10))
                .min_size(Vec2::new(ui.available_width(), 34.0));
                if ui.add(priv_btn).clicked() {
                    self.navigate_to(ActiveView::Privacy);
                    self.menu_open = false;
                }

                let fb_btn = egui::Button::new(
                    RichText::new("Feedback (GitHub)")
                        .color(if dark {
                            Color32::from_rgb(203, 213, 225)
                        } else {
                            Color32::from_rgb(71, 85, 105)
                        })
                        .strong(),
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::NONE)
                .corner_radius(egui::CornerRadius::same(10))
                .min_size(Vec2::new(ui.available_width(), 34.0));
                if ui.add(fb_btn).clicked() {
                    let _ = open::that(GITHUB_REPO_URL);
                    self.menu_open = false;
                }
            });
    }

    fn render_home(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let muted = muted_text(dark);
        let emerald = Color32::from_rgb(16, 185, 129);
        let blue = Color32::from_rgb(37, 99, 235);

        ui.add_space(6.0);

        ui.columns(2, |cols| {
            // Left: ambient decorative pastel radar animation (no fake devices)
            modern_card(dark, None).show(&mut cols[0], |ui| {
                ui.set_min_height(292.0);
                paint_ambient_home_radar(ui, dark);
            });

            // Right: existing Home screen options / buttons stacked cleanly
            cols[1].vertical(|ui| {
                // Stream Device Card
                let stream_status = if self.client.is_some() {
                    Some(format!("Connected to {}", self.connected_name))
                } else {
                    None
                };
                modern_card(dark, Some(Color32::from_rgba_unmultiplied(37, 99, 235, 130)))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(40.0, 40.0), egui::Sense::hover());
                            let p = ui.painter();
                            p.rect_filled(r, egui::CornerRadius::same(12), Color32::from_rgba_unmultiplied(37, 99, 235, if dark { 55 } else { 28 }));
                            p.circle_stroke(r.center(), 10.0, Stroke::new(2.0_f32, blue));
                            p.circle_filled(r.center(), 3.2, blue);
                            ui.vertical(|ui| {
                                ui.label(RichText::new("Stream Device").size(19.0).strong());
                                if let Some(status) = stream_status {
                                    ui.label(RichText::new(status).size(12.5).color(muted));
                                }
                            });
                        });
                        ui.add_space(16.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if self.client.is_some() {
                                        "Open Connected Browser  >"
                                    } else {
                                        "Stream Device  >"
                                    })
                                    .color(Color32::WHITE)
                                    .strong(),
                                )
                                .fill(blue)
                                .stroke(Stroke::NONE)
                                .corner_radius(egui::CornerRadius::same(99))
                                .min_size(Vec2::new(ui.available_width().max(186.0), 38.0)),
                            )
                            .clicked()
                        {
                            self.navigate_to(ActiveView::Browse);
                        }
                    });

                ui.add_space(14.0);

                // Share Device Card
                let share_connected = self.share_running && android_server::is_client_connected();
                modern_card(
                    dark,
                    Some(if self.share_running {
                        emerald
                    } else {
                        Color32::from_rgba_unmultiplied(16, 185, 129, 95)
                    }),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(40.0, 40.0), egui::Sense::hover());
                        let p = ui.painter();
                        p.rect_filled(r, egui::CornerRadius::same(12), Color32::from_rgba_unmultiplied(16, 185, 129, if dark { 52 } else { 28 }));
                        p.circle_stroke(r.center(), 10.5, Stroke::new(1.8_f32, emerald));
                        p.circle_stroke(r.center(), 5.8, Stroke::new(1.8_f32, emerald));
                        p.circle_filled(r.center(), 2.2, emerald);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Share Device").size(19.0).strong());
                            if self.share_running {
                                ui.horizontal(|ui| {
                                    paint_status_dot(ui, emerald, true);
                                    ui.label(
                                        RichText::new(if share_connected { "Connected" } else { "Running" })
                                            .size(12.5)
                                            .color(emerald),
                                    );
                                });
                            }
                        });
                    });
                    ui.add_space(16.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(if self.share_running {
                                    "Manage Sharing  >"
                                } else {
                                    "Share Device  >"
                                })
                                .color(Color32::WHITE)
                                .strong(),
                            )
                            .fill(Color32::from_rgb(5, 150, 105))
                            .stroke(Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(99))
                            .min_size(Vec2::new(ui.available_width().max(186.0), 38.0)),
                        )
                        .clicked()
                    {
                        self.navigate_to(ActiveView::Share);
                    }
                });
            });
        });

        ui.add_space(18.0);
        modern_card(dark, None).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Recent History").size(16.5).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("View all  ›").size(12.0).strong())
                                .corner_radius(egui::CornerRadius::same(99)),
                        )
                        .clicked()
                    {
                        self.navigate_to(ActiveView::History);
                    }
                });
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(6.0);
            if self.history.is_empty() {
                ui.label(RichText::new("No history yet.").color(muted));
            } else {
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for item in self.history.iter().take(20) {
                        let (label, prep, color) = action_meta(&item.action);
                        let row_w = ui.available_width().max(240.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(row_w, 34.0),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new(format_ts(item.ts_secs))
                                        .small()
                                        .color(muted),
                                );
                                if item.size > 0 {
                                    ui.label(
                                        RichText::new(format_size(item.size))
                                            .small()
                                            .monospace()
                                            .color(muted),
                                    );
                                }
                                let left_w = ui.available_width().max(100.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(left_w, 32.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        egui::Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), if dark { 46 } else { 28 }))
                                            .corner_radius(egui::CornerRadius::same(99))
                                            .inner_margin(egui::Margin::symmetric(8, 3))
                                            .show(ui, |ui| {
                                                ui.label(RichText::new(label).size(10.5).strong().color(color));
                                            });
                                        ui.add(
                                            egui::Label::new(RichText::new(&item.file_name).strong())
                                                .truncate(),
                                        )
                                        .on_hover_text(format!(
                                            "{} ({} {})",
                                            item.file_name, prep, item.peer_name
                                        ));
                                    },
                                );
                            },
                        );
                        ui.separator();
                    }
                });
            }
        });
    }

    fn render_history(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let muted = muted_text(dark);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Activity History").size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.history.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Clear History").color(Color32::from_rgb(225, 29, 72)).strong())
                                .corner_radius(egui::CornerRadius::same(99)),
                        )
                        .clicked()
                {
                    self.history.clear();
                    save_history(&self.history);
                }
            });
        });
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            for (id, label) in [
                ("all", "All"),
                ("live", "Live"),
                ("download", "Downloaded"),
                ("move", "Moved"),
                ("upload", "Uploaded"),
            ] {
                let active = self.history_filter == id;
                let pill = egui::Button::new(
                    RichText::new(label)
                        .size(12.0)
                        .strong()
                        .color(if active { Color32::WHITE } else { ui.visuals().text_color() }),
                )
                .fill(if active {
                    Color32::from_rgb(37, 99, 235)
                } else {
                    surface_bg(dark)
                })
                .stroke(Stroke::new(
                    1.0_f32,
                    if active { Color32::from_rgb(37, 99, 235) } else { card_border(dark) },
                ))
                .corner_radius(egui::CornerRadius::same(99));
                if ui.add(pill).clicked() {
                    self.history_filter = id.to_string();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.history_query)
                        .hint_text("Search…")
                        .desired_width(180.0),
                );
            });
        });
        ui.add_space(10.0);

        let q = self.history_query.trim().to_lowercase();
        let filtered: Vec<&HistoryEntry> = self
            .history
            .iter()
            .filter(|h| {
                let action_ok = match self.history_filter.as_str() {
                    "all" => true,
                    "live" => h.action == "live" || h.action == "stream",
                    other => h.action == other,
                };
                action_ok
                    && (q.is_empty()
                        || h.file_name.to_lowercase().contains(&q)
                        || h.peer_name.to_lowercase().contains(&q)
                        || h.detail.to_lowercase().contains(&q))
            })
            .collect();

        if filtered.is_empty() {
            modern_card(dark, None).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(20.0);
                    ui.label(RichText::new("No matching history entries yet.").color(muted));
                    ui.add_space(20.0);
                });
            });
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            for item in filtered {
                let (label, prep, color) = action_meta(&item.action);
                modern_card(dark, None)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        let row_w = ui.available_width().max(240.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(row_w, 24.0),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.label(RichText::new(format_ts(item.ts_secs)).small().color(muted));
                                if item.size > 0 {
                                    ui.label(
                                        RichText::new(format_size(item.size))
                                            .small()
                                            .monospace()
                                            .color(muted),
                                    );
                                }
                                let left_w = ui.available_width().max(100.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(left_w, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        egui::Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), if dark { 46 } else { 28 }))
                                            .corner_radius(egui::CornerRadius::same(99))
                                            .inner_margin(egui::Margin::symmetric(8, 2))
                                            .show(ui, |ui| {
                                                ui.label(RichText::new(label.to_uppercase()).size(10.0).strong().color(color));
                                            });
                                        ui.add(
                                            egui::Label::new(RichText::new(&item.file_name).strong())
                                                .truncate(),
                                        )
                                        .on_hover_text(&item.file_name);
                                    },
                                );
                            },
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{prep} {}  •  {}", item.peer_name, item.detail))
                                    .small()
                                    .color(muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&item.detail);
                    });
                ui.add_space(6.0);
            }
        });
    }

    fn render_browse_login(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let muted = muted_text(dark);
        let phones: Vec<DiscoveredPhone> = self.discovery.list();
        ui.add_space(8.0);
        ui.heading(RichText::new("Stream Remote Device").size(24.0).strong());
        ui.add_space(12.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        modern_card(dark, None).show(ui, |ui| {
                let radar_peers = build_radar_peers(&phones, &self.ble_peers);
                if self.busy {
                    let target_name = if self.connected_name.is_empty() {
                        if self.host_input.is_empty() { "Host" } else { self.host_input.as_str() }
                    } else {
                        self.connected_name.as_str()
                    };
                    if paint_connection_wave(ui, target_name, &self.connected_platform, &self.connect_status, dark) {
                        self.cancel_connecting();
                    }
                } else {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Nearby Device").size(16.0).strong());
                        ui.label(
                            RichText::new(if !radar_peers.is_empty() {
                                format!("{} nearby", radar_peers.len())
                            } else {
                                "Scanning…".to_string()
                            })
                            .color(if radar_peers.is_empty() {
                                muted
                            } else {
                                Color32::from_rgb(16, 185, 129)
                            }),
                        );
                    });
                    ui.add_space(4.0);
                    let selected_name = if !self.host_input.is_empty() {
                        phones
                            .iter()
                            .find(|p| self.host_input == p.host && self.port_input == p.port.to_string())
                            .map(|p| p.name.as_str())
                            .unwrap_or("")
                    } else {
                        ""
                    };
                    if let Some(idx) = paint_radar_orbit_stage(ui, &radar_peers, selected_name, dark) {
                        if let Some(rp) = radar_peers.get(idx) {
                            if let Some(li) = rp.lan_idx {
                                if let Some(p) = phones.get(li) {
                                    let target = (p.host.clone(), p.port, p.name.clone(), p.platform.clone());
                                    self.connect_with_fp(Some(target), p.tls_fp.clone());
                                }
                            } else if let Some(bi) = rp.ble_idx {
                                if let Some(bp) = self.ble_peers.get(bi).cloned() {
                                    self.connect_via_ble(bp);
                                }
                            }
                        }
                    }
                }

                if radar_peers.len() > 6 && !self.busy {
                    ui.add_space(6.0);
                    let mut lan_target: Option<((String, u16, String, String), String)> = None;
                    let mut ble_target: Option<BleDiscoveredPeer> = None;
                    for rp in radar_peers.iter().skip(6) {
                        let tag = if rp.is_ble { " · BLE" } else { "" };
                        let btn = egui::Button::new(
                            RichText::new(format!("{}{tag}  •  Click to connect", rp.name)).strong(),
                        )
                        .corner_radius(egui::CornerRadius::same(12))
                        .min_size(Vec2::new(ui.available_width(), 34.0));
                        if ui.add(btn).clicked() {
                            if let Some(li) = rp.lan_idx {
                                if let Some(p) = phones.get(li) {
                                    lan_target = Some((
                                        (p.host.clone(), p.port, p.name.clone(), p.platform.clone()),
                                        p.tls_fp.clone(),
                                    ));
                                }
                            } else if let Some(bi) = rp.ble_idx {
                                ble_target = self.ble_peers.get(bi).cloned();
                            }
                        }
                        ui.add_space(4.0);
                    }
                    if let Some((target, fp)) = lan_target {
                        self.connect_with_fp(Some(target), fp);
                    } else if let Some(peer) = ble_target {
                        self.connect_via_ble(peer);
                    }
                }

                if self.platform_caps.ble_available && !self.busy {
                    let due = match self.ble_last_scan_finished {
                        None => true,
                        Some(t) => t.elapsed() >= std::time::Duration::from_secs(2),
                    };
                    if !self.ble_scanning && due {
                        self.start_ble_scan(false);
                    }
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(600));
                }
            });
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

        let dark = ui.visuals().dark_mode;
        let connected_tooltip = self
            .client
            .as_ref()
            .map(|c| format!("Connected · {}", c.security_badge()))
            .unwrap_or_else(|| "Connected".to_string());
        let mut do_disconnect = false;
        let mut do_refresh = false;
        let mut do_upload = false;
        let dev_name = if self.connected_name.is_empty() {
            "Device".to_string()
        } else {
            self.connected_name.clone()
        };
        let dev_platform = self.connected_platform.clone();

        let rail_w = 108.0_f32;
        let total_h = ui.available_height().max(260.0);

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;

            // Left vertical control rail (NO address or PIN shown!)
            egui::Frame::new()
                .fill(surface_bg(dark))
                .stroke(Stroke::new(1.0_f32, card_border(dark)))
                .corner_radius(egui::CornerRadius::same(16))
                .inner_margin(egui::Margin::symmetric(8, 12))
                .show(ui, |ui| {
                    ui.set_width(rail_w - 16.0);
                    ui.set_min_height((total_h - 24.0).max(240.0));
                    ui.vertical_centered(|ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;

                        // Red Disconnect button at top of vertical column
                        let disc_btn = egui::Button::new(
                            RichText::new("Disconnect")
                                .color(Color32::WHITE)
                                .size(11.5)
                                .strong(),
                        )
                        .fill(Color32::from_rgb(225, 29, 72))
                        .stroke(Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(99))
                        .min_size(Vec2::new(rail_w - 18.0, 30.0));
                        if ui
                            .add(disc_btn)
                            .on_hover_text("Disconnect and return to Stream Device")
                            .clicked()
                        {
                            do_disconnect = true;
                        }

                        ui.add_space(2.0);
                        ui.separator();
                        ui.add_space(2.0);

                        // Shared device icon + name
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::new(34.0, 34.0), egui::Sense::hover());
                        ui.painter().circle_filled(
                            icon_rect.center(),
                            16.0,
                            Color32::from_rgba_unmultiplied(16, 185, 129, if dark { 42 } else { 26 }),
                        );
                        paint_device_glyph_vector(
                            ui.painter(),
                            icon_rect.center(),
                            &dev_platform,
                            Color32::from_rgb(5, 150, 105),
                            0.95,
                        );
                        ui.add(
                            egui::Label::new(RichText::new(&dev_name).strong().size(12.0)).wrap(),
                        )
                        .on_hover_text(&dev_name);

                        // Connected status: ONLY a green dot that blinks every 3 seconds
                        paint_blink_dot_3s(
                            ui,
                            Color32::from_rgb(16, 185, 129),
                            &connected_tooltip,
                        );

                        ui.add_space(2.0);
                        ui.separator();
                        ui.add_space(2.0);

                        // Grid view, List view, Upload (symbol only), Refresh (symbol only)
                        if rail_icon_button(
                            ui,
                            self.view_grid,
                            true,
                            dark,
                            "Grid view",
                            paint_grid_icon,
                        )
                        .clicked()
                        {
                            self.view_grid = true;
                        }
                        if rail_icon_button(
                            ui,
                            !self.view_grid,
                            true,
                            dark,
                            "List view",
                            paint_list_icon,
                        )
                        .clicked()
                        {
                            self.view_grid = false;
                        }
                        if rail_icon_button(
                            ui,
                            false,
                            self.active_cancel.is_none(),
                            dark,
                            "Upload",
                            paint_upload_icon,
                        )
                        .clicked()
                        {
                            do_upload = true;
                        }
                        if rail_icon_button(
                            ui,
                            false,
                            true,
                            dark,
                            "Refresh",
                            paint_refresh_icon,
                        )
                        .clicked()
                        {
                            do_refresh = true;
                        }
                    });
                });

            // Right full-height explorer pane
            ui.vertical(|ui| {
        // Breadcrumbs + filter
        ui.horizontal(|ui| {
            if !self.current_path.is_empty() && ui.button("Up").clicked() {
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
        } else if self.view_grid {
            let is_dark = ui.visuals().dark_mode;
            let card_fill = if is_dark {
                Color32::from_rgb(30, 41, 59)
            } else {
                Color32::WHITE
            };
            let card_hover = if is_dark {
                Color32::from_rgb(51, 65, 85)
            } else {
                Color32::from_rgb(248, 250, 252)
            };
            let card_stroke_idle = if is_dark {
                Color32::from_rgb(51, 65, 85)
            } else {
                Color32::from_rgb(226, 232, 240)
            };
            let card_stroke_hover = Color32::from_rgb(96, 165, 250);
            let title_color = if is_dark {
                Color32::from_rgb(241, 245, 249)
            } else {
                Color32::from_rgb(15, 23, 42)
            };
            let sub_color = if is_dark {
                Color32::from_rgb(148, 163, 184)
            } else {
                Color32::from_rgb(100, 116, 139)
            };
            let dot_color = if is_dark {
                Color32::from_rgb(203, 213, 225)
            } else {
                Color32::from_rgb(71, 85, 105)
            };
            let more_hover_bg = if is_dark {
                Color32::from_rgb(71, 85, 105)
            } else {
                Color32::from_rgb(226, 232, 240)
            };

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let gap = 8.0_f32;
                    let avail_w = (ui.available_width() - 10.0).max(300.0);
                    let target_w = 148.0_f32;
                    let cols = ((avail_w + gap) / (target_w + gap))
                        .floor()
                        .clamp(2.0, 7.0) as usize;
                    let card_w = ((avail_w - (cols as f32 - 1.0) * gap) / cols as f32)
                        .floor()
                        .max(122.0);
                    let card_pad = 6.0_f32;
                    let preview_h = 54.0_f32;
                    let bottom_h = 32.0_f32;
                    let card_h = card_pad + preview_h + 6.0 + bottom_h + card_pad;

                    for row in filtered.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for entry in row {
                                let vis = classify_entry(entry);
                                let (card_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(card_w, card_h),
                                    egui::Sense::hover(),
                                );
                                let more_rect = egui::Rect::from_min_size(
                                    egui::pos2(
                                        card_rect.right() - card_pad - 22.0,
                                        card_rect.top() + card_pad + preview_h + 6.0 + 4.0,
                                    ),
                                    Vec2::new(22.0, 24.0),
                                );
                                let card_resp = ui
                                    .interact(
                                        card_rect,
                                        ui.make_persistent_id(("ps_grid_card", &entry.path)),
                                        egui::Sense::click(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(&entry.name);
                                let more_resp = ui
                                    .interact(
                                        more_rect,
                                        ui.make_persistent_id(("ps_grid_more", &entry.path)),
                                        egui::Sense::click(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text("Options");

                                let painter = ui.painter();
                                let is_hovered = card_resp.hovered() || more_resp.hovered();
                                painter.rect(
                                    card_rect,
                                    egui::CornerRadius::same(12),
                                    if is_hovered { card_hover } else { card_fill },
                                    Stroke::new(
                                        1.0_f32,
                                        if is_hovered {
                                            card_stroke_hover
                                        } else {
                                            card_stroke_idle
                                        },
                                    ),
                                    egui::StrokeKind::Inside,
                                );

                                // Compact rounded preview box
                                let preview_rect = egui::Rect::from_min_size(
                                    card_rect.min + egui::vec2(card_pad, card_pad),
                                    Vec2::new(card_w - card_pad * 2.0, preview_h),
                                );
                                painter.rect_filled(
                                    preview_rect,
                                    egui::CornerRadius::same(8),
                                    vis.bg,
                                );

                                if entry.is_dir {
                                    draw_entry_icon(
                                        painter,
                                        preview_rect.center(),
                                        28.0,
                                        vis.kind,
                                        vis.fg,
                                    );
                                } else {
                                    let icon_center =
                                        egui::pos2(preview_rect.center().x, preview_rect.center().y - 7.0);
                                    draw_entry_icon(painter, icon_center, 22.0, vis.kind, vis.fg);

                                    let badge_galley = painter.layout_no_wrap(
                                        vis.badge.clone(),
                                        egui::FontId::proportional(9.0),
                                        vis.fg,
                                    );
                                    let pill_size = badge_galley.size() + egui::vec2(10.0, 2.5);
                                    let pill_rect = egui::Rect::from_center_size(
                                        egui::pos2(
                                            preview_rect.center().x,
                                            preview_rect.center().y + 15.0,
                                        ),
                                        pill_size,
                                    );
                                    let pill_bg = Color32::from_rgba_unmultiplied(
                                        vis.fg.r(),
                                        vis.fg.g(),
                                        vis.fg.b(),
                                        36,
                                    );
                                    painter.rect_filled(
                                        pill_rect,
                                        egui::CornerRadius::same(5),
                                        pill_bg,
                                    );
                                    painter.galley(
                                        pill_rect.center() - badge_galley.size() * 0.5,
                                        badge_galley,
                                        vis.fg,
                                    );
                                }

                                // Bottom row: truncated name + subtitle on left, painted 3-dot button on right
                                let text_left = card_rect.left() + card_pad + 2.0;
                                let text_top = preview_rect.bottom() + 6.0;
                                let text_w = (more_rect.left() - text_left - 3.0).max(24.0);
                                let name_rect = egui::Rect::from_min_size(
                                    egui::pos2(text_left, text_top),
                                    Vec2::new(text_w, 16.0),
                                );
                                let sub_rect = egui::Rect::from_min_size(
                                    egui::pos2(text_left, text_top + 16.0),
                                    Vec2::new(text_w, 14.0),
                                );

                                let mut name_job = egui::text::LayoutJob::single_section(
                                    entry.name.clone(),
                                    egui::TextFormat {
                                        font_id: egui::FontId::proportional(12.5),
                                        color: title_color,
                                        ..Default::default()
                                    },
                                );
                                name_job.wrap = egui::text::TextWrapping {
                                    max_width: text_w,
                                    max_rows: 1,
                                    break_anywhere: true,
                                    overflow_character: Some('…'),
                                };
                                let name_galley = painter.layout_job(name_job);
                                painter.with_clip_rect(name_rect).galley(
                                    egui::pos2(
                                        name_rect.left(),
                                        name_rect.center().y - name_galley.size().y * 0.5,
                                    ),
                                    name_galley,
                                    title_color,
                                );

                                let sub_text = if entry.is_dir {
                                    "Folder".to_string()
                                } else {
                                    format_size(entry.size)
                                };
                                let sub_galley = painter.layout_no_wrap(
                                    sub_text,
                                    egui::FontId::proportional(10.5),
                                    sub_color,
                                );
                                painter.with_clip_rect(sub_rect).galley(
                                    egui::pos2(
                                        sub_rect.left(),
                                        sub_rect.center().y - sub_galley.size().y * 0.5,
                                    ),
                                    sub_galley,
                                    sub_color,
                                );

                                paint_more_vert(
                                    painter,
                                    more_rect,
                                    more_resp.hovered(),
                                    dot_color,
                                    more_hover_bg,
                                );

                                if more_resp.clicked() {
                                    self.action_entry = Some(entry.clone());
                                } else if card_resp.clicked() {
                                    if entry.is_dir {
                                        self.refresh_dir(entry.path.clone());
                                    } else {
                                        self.action_entry = Some(entry.clone());
                                    }
                                }
                            }
                        });
                        ui.add_space(gap);
                    }
                });
        } else {
            let is_dark = ui.visuals().dark_mode;
            let card_fill = if is_dark {
                Color32::from_rgb(30, 41, 59)
            } else {
                Color32::WHITE
            };
            let card_hover = if is_dark {
                Color32::from_rgb(51, 65, 85)
            } else {
                Color32::from_rgb(248, 250, 252)
            };
            let card_stroke_idle = if is_dark {
                Color32::from_rgb(51, 65, 85)
            } else {
                Color32::from_rgb(226, 232, 240)
            };
            let card_stroke_hover = Color32::from_rgb(96, 165, 250);
            let title_color = if is_dark {
                Color32::from_rgb(241, 245, 249)
            } else {
                Color32::from_rgb(15, 23, 42)
            };
            let sub_color = if is_dark {
                Color32::from_rgb(148, 163, 184)
            } else {
                Color32::from_rgb(100, 116, 139)
            };
            let dot_color = if is_dark {
                Color32::from_rgb(203, 213, 225)
            } else {
                Color32::from_rgb(71, 85, 105)
            };
            let more_hover_bg = if is_dark {
                Color32::from_rgb(71, 85, 105)
            } else {
                Color32::from_rgb(226, 232, 240)
            };

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let row_w = (ui.available_width() - 8.0).max(260.0);
                    let row_h = 62.0_f32;
                    for entry in filtered {
                        let vis = classify_entry(&entry);
                        let (row_rect, _) =
                            ui.allocate_exact_size(Vec2::new(row_w, row_h), egui::Sense::hover());
                        let more_rect = egui::Rect::from_min_size(
                            egui::pos2(row_rect.right() - 10.0 - 30.0, row_rect.center().y - 15.0),
                            Vec2::new(30.0, 30.0),
                        );
                        let row_resp = ui
                            .interact(
                                row_rect,
                                ui.make_persistent_id(("ps_list_row", &entry.path)),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(&entry.name);
                        let more_resp = ui
                            .interact(
                                more_rect,
                                ui.make_persistent_id(("ps_list_more", &entry.path)),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Options");

                        let painter = ui.painter();
                        let is_hovered = row_resp.hovered() || more_resp.hovered();
                        painter.rect(
                            row_rect,
                            egui::CornerRadius::same(14),
                            if is_hovered { card_hover } else { card_fill },
                            Stroke::new(
                                1.0_f32,
                                if is_hovered {
                                    card_stroke_hover
                                } else {
                                    card_stroke_idle
                                },
                            ),
                            egui::StrokeKind::Inside,
                        );

                        let icon_rect = egui::Rect::from_min_size(
                            egui::pos2(row_rect.left() + 10.0, row_rect.center().y - 22.0),
                            Vec2::new(44.0, 44.0),
                        );
                        painter.rect_filled(icon_rect, egui::CornerRadius::same(12), vis.bg);
                        draw_entry_icon(painter, icon_rect.center(), 24.0, vis.kind, vis.fg);

                        let meta_text = if entry.is_dir {
                            format_ts(entry.modified_timestamp)
                        } else {
                            format!("{}  •  {}", format_size(entry.size), format_ts(entry.modified_timestamp))
                        };
                        let meta_galley = painter.layout_no_wrap(
                            meta_text,
                            egui::FontId::proportional(11.5),
                            sub_color,
                        );
                        let meta_right = more_rect.left() - 10.0;
                        painter.galley(
                            egui::pos2(
                                meta_right - meta_galley.size().x,
                                row_rect.center().y - meta_galley.size().y * 0.5,
                            ),
                            meta_galley.clone(),
                            sub_color,
                        );

                        let text_left = icon_rect.right() + 12.0;
                        let text_w = (meta_right - meta_galley.size().x - text_left - 12.0).max(40.0);
                        let name_rect = egui::Rect::from_min_size(
                            egui::pos2(text_left, row_rect.top() + 12.0),
                            Vec2::new(text_w, 20.0),
                        );
                        let mut name_job = egui::text::LayoutJob::single_section(
                            entry.name.clone(),
                            egui::TextFormat {
                                font_id: egui::FontId::proportional(13.5),
                                color: title_color,
                                ..Default::default()
                            },
                        );
                        name_job.wrap = egui::text::TextWrapping {
                            max_width: text_w,
                            max_rows: 1,
                            break_anywhere: true,
                            overflow_character: Some('…'),
                        };
                        let name_galley = painter.layout_job(name_job);
                        painter.with_clip_rect(name_rect).galley(
                            egui::pos2(
                                name_rect.left(),
                                name_rect.center().y - name_galley.size().y * 0.5,
                            ),
                            name_galley,
                            title_color,
                        );

                        let sub_text = if entry.is_dir {
                            "Folder".to_string()
                        } else {
                            format_size(entry.size)
                        };
                        let sub_galley = painter.layout_no_wrap(
                            sub_text,
                            egui::FontId::proportional(11.5),
                            sub_color,
                        );
                        painter.galley(
                            egui::pos2(text_left, row_rect.top() + 33.0),
                            sub_galley,
                            sub_color,
                        );

                        paint_more_vert(
                            painter,
                            more_rect,
                            more_resp.hovered(),
                            dot_color,
                            more_hover_bg,
                        );

                        if more_resp.clicked() {
                            self.action_entry = Some(entry.clone());
                        } else if row_resp.clicked() {
                            if entry.is_dir {
                                self.refresh_dir(entry.path.clone());
                            } else {
                                self.action_entry = Some(entry.clone());
                            }
                        }
                        ui.add_space(6.0);
                    }
                });
        }
            });
        });

        if do_disconnect {
            self.disconnect();
        } else if do_refresh {
            self.refresh_dir(self.current_path.clone());
        } else if do_upload {
            if let Some(files) = rfd::FileDialog::new().pick_files() {
                self.start_upload_paths(files);
            }
        }
    }

    fn render_share_panel(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let muted = muted_text(dark);
        let emerald = Color32::from_rgb(16, 185, 129);
        let blue = Color32::from_rgb(37, 99, 235);

        ui.add_space(8.0);
        ui.heading(RichText::new("Share Any Folder from This PC").size(24.0).strong());
        ui.add_space(12.0);

        if let Some(ref err) = self.share_error {
            ui.colored_label(Color32::from_rgb(220, 38, 38), err);
            ui.add_space(6.0);
        }

        let client_connected = self.share_running && android_server::is_client_connected();

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if client_connected {
            modern_card(dark, Some(emerald)).show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(12.0);
                    let (check_rect, _) = ui.allocate_exact_size(Vec2::new(72.0, 72.0), egui::Sense::hover());
                    let c = check_rect.center();
                    let p = ui.painter();
                    p.circle_filled(c, 34.0, emerald);
                    let stroke = Stroke::new(4.8_f32, Color32::WHITE);
                    p.line_segment([egui::pos2(c.x - 14.0, c.y + 1.0), egui::pos2(c.x - 4.0, c.y + 11.0)], stroke);
                    p.line_segment([egui::pos2(c.x - 4.0, c.y + 11.0), egui::pos2(c.x + 15.0, c.y - 10.0)], stroke);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let spacer = ((ui.available_width() - 290.0) * 0.5).max(0.0);
                        ui.add_space(spacer);
                        paint_status_dot(ui, emerald, true);
                        ui.label(
                            RichText::new("Connected — File Sharing Active")
                                .size(20.0)
                                .strong()
                                .color(emerald),
                        );
                    });
                    ui.add_space(10.0);
                });
            });
            return;
        }

        modern_card(dark, if self.share_running { Some(emerald) } else { None }).show(ui, |ui| {
            ui.label(RichText::new("Shared Folder").size(15.0).strong());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let edit_w = (ui.available_width() - 108.0).max(160.0);
                ui.add_enabled(
                    !self.share_running,
                    egui::TextEdit::singleline(&mut self.share_root).desired_width(edit_w),
                );
                if ui
                    .add_enabled(
                        !self.share_running,
                        egui::Button::new("Browse…").corner_radius(egui::CornerRadius::same(10)),
                    )
                    .clicked()
                {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        self.share_root = dir.display().to_string();
                    }
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Port:").strong());
                ui.add_enabled(
                    !self.share_running,
                    egui::TextEdit::singleline(&mut self.share_port).desired_width(84.0),
                );
            });
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);

            // Always show Nearby Device radar & scan immediately when entering Share Device
            let share_port_num: u16 = self.share_port.trim().parse().unwrap_or(DEFAULT_PORT);
            let nearby_lan: Vec<DiscoveredPhone> = self
                .discovery
                .list()
                .into_iter()
                .filter(|p| {
                    !(p.host == self.share_ip && p.port == share_port_num)
                        && !p.name.eq_ignore_ascii_case(&self.own_name)
                })
                .collect();
            if self.platform_caps.ble_available && !self.busy {
                let due = match self.ble_last_scan_finished {
                    None => true,
                    Some(t) => t.elapsed() >= std::time::Duration::from_secs(2),
                };
                if !self.ble_scanning && due {
                    self.start_ble_scan(false);
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(600));
            }
            let share_radar_peers = build_radar_peers(&nearby_lan, &self.ble_peers);
            let total_nearby = share_radar_peers.len();
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Nearby Device").size(16.0).strong());
                ui.horizontal(|ui| {
                    let caption = if total_nearby == 0 {
                        "Scanning…".to_string()
                    } else {
                        format!("{total_nearby} nearby")
                    };
                    let spacer = ((ui.available_width() - 108.0) * 0.5).max(0.0);
                    ui.add_space(spacer);
                    paint_status_dot(ui, emerald, true);
                    ui.label(RichText::new(caption).color(emerald).strong());
                });
            });
            ui.add_space(4.0);
            if let Some(idx) = paint_radar_orbit_stage(ui, &share_radar_peers, "", dark) {
                if let Some(rp) = share_radar_peers.get(idx) {
                    if let Some(li) = rp.lan_idx {
                        if let Some(p) = nearby_lan.get(li) {
                            let target = (p.host.clone(), p.port, p.name.clone(), p.platform.clone());
                            let fp = p.tls_fp.clone();
                            self.navigate_to(ActiveView::Browse);
                            self.connect_with_fp(Some(target), fp);
                        }
                    } else if let Some(bi) = rp.ble_idx {
                        if let Some(bp) = self.ble_peers.get(bi).cloned() {
                            self.navigate_to(ActiveView::Browse);
                            self.connect_via_ble(bp);
                        }
                    }
                }
            }
            if share_radar_peers.len() > 6 {
                ui.add_space(6.0);
                let mut lan_target: Option<((String, u16, String, String), String)> = None;
                let mut ble_target: Option<BleDiscoveredPeer> = None;
                for rp in share_radar_peers.iter().skip(6) {
                    let tag = if rp.is_ble { " · BLE" } else { "" };
                    let btn = egui::Button::new(
                        RichText::new(format!("{}{tag}  •  Click to connect", rp.name)).strong(),
                    )
                    .corner_radius(egui::CornerRadius::same(12))
                    .min_size(Vec2::new(ui.available_width(), 34.0));
                    if ui.add(btn).clicked() {
                        if let Some(li) = rp.lan_idx {
                            if let Some(p) = nearby_lan.get(li) {
                                lan_target = Some((
                                    (p.host.clone(), p.port, p.name.clone(), p.platform.clone()),
                                    p.tls_fp.clone(),
                                ));
                            }
                        } else if let Some(bi) = rp.ble_idx {
                            ble_target = self.ble_peers.get(bi).cloned();
                        }
                    }
                    ui.add_space(4.0);
                }
                if let Some((target, fp)) = lan_target {
                    self.navigate_to(ActiveView::Browse);
                    self.connect_with_fp(Some(target), fp);
                } else if let Some(peer) = ble_target {
                    self.navigate_to(ActiveView::Browse);
                    self.connect_via_ble(peer);
                }
            }
            ui.add_space(10.0);

            if self.share_running {
                let live_ip = detect_local_ipv4()
                    .map(|i| i.to_string())
                    .unwrap_or_else(|| self.share_ip.clone());
                if !live_ip.is_empty() && live_ip != "0.0.0.0" {
                    self.share_ip = live_ip.clone();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Address:").color(muted));
                        ui.label(
                            RichText::new(format!("http://{live_ip}:{}/", self.share_port))
                                .monospace()
                                .size(14.0)
                                .strong()
                                .color(blue),
                        );
                    });
                } else {
                    ui.label(
                        RichText::new("Offline — Wi-Fi Direct auto-starts when a device connects")
                            .color(Color32::from_rgb(217, 119, 6)),
                    );
                }
            } else if ui
                .add(
                    egui::Button::new(RichText::new("Start Server").color(Color32::WHITE).strong())
                        .fill(blue)
                        .stroke(Stroke::NONE)
                        .corner_radius(egui::CornerRadius::same(99))
                        .min_size(Vec2::new(150.0, 38.0)),
                )
                .clicked()
            {
                self.start_share_server();
            }
        });
        });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        let muted = muted_text(dark);
        ui.add_space(8.0);
        ui.heading(RichText::new("Settings").size(24.0).strong());
        ui.label(RichText::new(format!("This device: {}", self.own_name)).color(muted));
        ui.add_space(12.0);

        modern_card(dark, None).show(ui, |ui| {
            ui.label(RichText::new("Download Folder").size(16.5).strong());
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(&self.settings.download_dir)
                        .monospace()
                        .color(Color32::from_rgb(16, 185, 129)),
                )
                .truncate(),
            )
            .on_hover_text(&self.settings.download_dir);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Choose Folder…").color(Color32::WHITE).strong())
                            .fill(Color32::from_rgb(5, 150, 105))
                            .stroke(Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(99)),
                    )
                    .clicked()
                {
                    let initial = PathBuf::from(&self.settings.download_dir);
                    let mut dialog = rfd::FileDialog::new();
                    if initial.is_dir() {
                        dialog = dialog.set_directory(&initial);
                    }
                    if let Some(dir) = dialog.pick_folder() {
                        self.settings.download_dir = dir.display().to_string();
                        save_settings(&self.settings);
                        self.status_note = Some(format!(
                            "Download folder updated: {}",
                            self.settings.download_dir
                        ));
                    }
                }
                if ui
                    .add(egui::Button::new("Reset to Default").corner_radius(egui::CornerRadius::same(99)))
                    .clicked()
                {
                    self.settings.download_dir = default_download_dir().display().to_string();
                    save_settings(&self.settings);
                    self.status_note = Some("Download folder reset to default.".to_string());
                }
            });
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
                    ui.label("X-Share does not collect personal information, files, file names, usage analytics, crash logs, tracking identifiers, or telemetry.");
                    ui.add_space(10.0);
                    ui.label(RichText::new("100% Offline Local Transfers").strong());
                    ui.label("All traffic goes directly between your devices over local Wi-Fi or hotspot with no cloud storage or third-party servers.");
                    ui.add_space(10.0);
                    ui.label(RichText::new("Security").strong());
                    ui.label("Local file access uses short-lived stream tokens over local Wi-Fi or hotspot with no PIN required for quick device-to-device sharing. The local address is hidden automatically once devices connect. Use only on trusted Wi-Fi or your personal hotspot.");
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
        // 1. File Action Modal (Live=red, Download=green, Move to=yellow, NO Copy to, upper-right X only)
        if let Some(entry) = self.action_entry.clone() {
            let mut close_action = false;
            egui::Window::new("action_menu_modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .fixed_size([290.0, 0.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(235.0);
                            ui.add(egui::Label::new(RichText::new(&entry.name).size(15.0).strong()).truncate());
                            ui.label(
                                RichText::new(if entry.is_dir {
                                    "Folder".to_string()
                                } else {
                                    format!("{} • {}", format_size(entry.size), format_ts(entry.modified_timestamp))
                                })
                                .small()
                                .color(Color32::GRAY),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                            if close_x_button(ui, "action_close", "Close").clicked() {
                                close_action = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.add_space(4.0);
                    if !entry.is_dir {
                        if ui
                            .add_sized(
                                [268.0, 34.0],
                                egui::Button::new(RichText::new("▶  Live").color(Color32::WHITE).strong())
                                    .fill(Color32::from_rgb(220, 38, 38)),
                            )
                            .clicked()
                        {
                            self.action_entry = None;
                            self.start_direct_stream(entry.clone());
                        }
                        ui.add_space(4.0);
                        if ui
                            .add_sized(
                                [268.0, 34.0],
                                egui::Button::new(RichText::new("⬇  Download").color(Color32::WHITE).strong())
                                    .fill(Color32::from_rgb(5, 150, 105)),
                            )
                            .clicked()
                        {
                            self.action_entry = None;
                            self.start_download(entry.clone());
                        }
                        ui.add_space(4.0);
                    }
                    if ui
                        .add_sized(
                            [268.0, 34.0],
                            egui::Button::new(
                                RichText::new("Move to…")
                                    .color(Color32::from_rgb(15, 23, 42))
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(234, 179, 8)),
                        )
                        .clicked()
                    {
                        self.action_entry = None;
                        self.move_system_choice = Some(entry.clone());
                    }
                    ui.add_space(6.0);
                    if ui
                        .add_sized(
                            [268.0, 30.0],
                            egui::Button::new(
                                RichText::new("Remove").color(Color32::from_rgb(220, 38, 38)),
                            ),
                        )
                        .clicked()
                    {
                        self.action_entry = None;
                        self.pending_delete = Some(entry.clone());
                    }
                });
            if close_action {
                self.action_entry = None;
            }
        }

        // 2. Delete confirmation modal (upper-right X, no bottom Cancel)
        if let Some(target) = self.pending_delete.clone() {
            let mut close_del = false;
            egui::Window::new("confirm_remove_modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Confirm Remove").size(15.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if close_x_button(ui, "del_close", "Close").clicked() {
                                close_del = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.label(format!("Remove '{}' from host device?", target.name));
                    ui.add_space(10.0);
                    if ui
                        .add_sized(
                            [220.0, 32.0],
                            egui::Button::new(RichText::new("Remove").color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(220, 38, 38)),
                        )
                        .clicked()
                    {
                        self.pending_delete = None;
                        self.delete_entry(target);
                    }
                });
            if close_del {
                self.pending_delete = None;
            }
        }

        // 3. Move Step 1: Choose destination system (This Device vs Host Device), upper-right X
        if let Some(item) = self.move_system_choice.clone() {
            let mut close_choice = false;
            let mut pick_local = false;
            let mut pick_host = false;
            let host_lbl = if self.connected_name.is_empty() {
                "Host Device".to_string()
            } else {
                self.connected_name.clone()
            };
            egui::Window::new("move_system_choice_modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .fixed_size([340.0, 0.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Move to which system?").size(15.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if close_x_button(ui, "mv_choice_close", "Close").clicked() {
                                close_choice = true;
                            }
                        });
                    });
                    ui.label(RichText::new(format!("Item: {}", item.name)).small().color(Color32::GRAY));
                    ui.separator();
                    ui.add_space(4.0);
                    if ui
                        .add_sized(
                            [316.0, 42.0],
                            egui::Button::new(
                                RichText::new(format!("This Device ({})", self.own_name))
                                    .color(Color32::from_rgb(15, 23, 42))
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(234, 179, 8)),
                        )
                        .clicked()
                    {
                        pick_local = true;
                    }
                    ui.label(
                        RichText::new("Moves the file off the host into a folder on this computer.")
                            .small()
                            .color(Color32::GRAY),
                    );
                    ui.add_space(8.0);
                    if ui
                        .add_sized(
                            [316.0, 42.0],
                            egui::Button::new(
                                RichText::new(format!("Host Device ({host_lbl})"))
                                    .color(Color32::WHITE)
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(37, 99, 235)),
                        )
                        .clicked()
                    {
                        pick_host = true;
                    }
                    ui.label(
                        RichText::new("Moves the item into another folder on the host device.")
                            .small()
                            .color(Color32::GRAY),
                    );
                });
            if close_choice {
                self.move_system_choice = None;
            } else if pick_local {
                self.move_system_choice = None;
                self.open_local_move_picker(item);
            } else if pick_host {
                self.move_system_choice = None;
                self.open_folder_picker(MoveCopyMode::Move, item);
            }
        }

        // 4. Move Step 2A: Remote Host folder picker modal (upper-right X, no bottom Cancel)
        let mut picker_nav: Option<String> = None;
        let mut picker_confirm = false;
        let mut picker_cancel = false;
        if let Some(ref fp) = self.folder_picker {
            let host_lbl = if self.connected_name.is_empty() {
                "Host Device".to_string()
            } else {
                self.connected_name.clone()
            };
            egui::Window::new("remote_move_picker_modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .fixed_size([390.0, 0.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(330.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Move on {host_lbl}")).size(15.0).strong(),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(RichText::new(&fp.item.name).small().color(Color32::GRAY))
                                    .truncate(),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                            if close_x_button(ui, "rem_mv_close", "Close").clicked() {
                                picker_cancel = true;
                            }
                        });
                    });
                    ui.separator();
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
                        egui::ScrollArea::vertical().max_height(210.0).show(ui, |ui| {
                            for f in &fp.folders {
                                if ui.button(format!("📁  {}", f.name)).clicked() {
                                    picker_nav = Some(f.path.clone());
                                }
                            }
                        });
                    }
                    ui.separator();
                    if ui
                        .add_sized(
                            [366.0, 34.0],
                            egui::Button::new(
                                RichText::new(format!("Move Here on {host_lbl}"))
                                    .color(Color32::from_rgb(15, 23, 42))
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(234, 179, 8)),
                        )
                        .clicked()
                    {
                        picker_confirm = true;
                    }
                });
        }
        if let Some(p) = picker_nav {
            self.load_picker_dir(p);
        } else if picker_confirm {
            self.confirm_move_copy();
        } else if picker_cancel {
            self.folder_picker = None;
        }

        // 5. Move Step 2B: Local Device folder picker modal (upper-right X, no bottom Cancel)
        let mut local_nav: Option<PathBuf> = None;
        let mut local_confirm: Option<(FileEntry, PathBuf)> = None;
        let mut local_cancel = false;
        if let Some(ref lp) = self.local_picker {
            egui::Window::new("local_move_picker_modal")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .fixed_size([410.0, 0.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.set_max_width(350.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("Move to This Device ({})", self.own_name))
                                        .size(15.0)
                                        .strong(),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(RichText::new(&lp.item.name).small().color(Color32::GRAY))
                                    .truncate(),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                            if close_x_button(ui, "loc_mv_close", "Close").clicked() {
                                local_cancel = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if let Some(parent) = lp.dir.parent() {
                            if ui.button("⬆ Up").clicked() {
                                local_nav = Some(parent.to_path_buf());
                            }
                        }
                        if ui.button("Browse…").clicked() {
                            if let Some(picked) = rfd::FileDialog::new().set_directory(&lp.dir).pick_folder() {
                                local_nav = Some(picked);
                            }
                        }
                        ui.add(
                            egui::Label::new(RichText::new(lp.dir.display().to_string()).small().monospace())
                                .truncate(),
                        );
                    });
                    ui.separator();
                    if lp.subfolders.is_empty() {
                        ui.label(RichText::new("No subfolders here.").color(Color32::GRAY));
                    } else {
                        egui::ScrollArea::vertical().max_height(210.0).show(ui, |ui| {
                            for (name, path) in &lp.subfolders {
                                if ui.button(format!("📁  {name}")).clicked() {
                                    local_nav = Some(path.clone());
                                }
                            }
                        });
                    }
                    ui.separator();
                    if ui
                        .add_sized(
                            [386.0, 34.0],
                            egui::Button::new(
                                RichText::new("Move Here")
                                    .color(Color32::from_rgb(15, 23, 42))
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(234, 179, 8)),
                        )
                        .clicked()
                    {
                        local_confirm = Some((lp.item.clone(), lp.dir.clone()));
                    }
                });
        }
        if let Some(dir) = local_nav {
            let subfolders = list_local_subfolders(&dir);
            if let Some(ref mut lp) = self.local_picker {
                lp.dir = dir;
                lp.subfolders = subfolders;
            }
        } else if let Some((item, dir)) = local_confirm {
            self.local_picker = None;
            self.start_move_to_local(item, dir);
        } else if local_cancel {
            self.local_picker = None;
        }

        // 6. Sleek dark circular progress ring for Download, Move & Upload (instant dismiss on Cancel)
        let active_prog = self.progress.lock().ok().and_then(|g| g.clone());
        if let Some(prog) = active_prog {
            let mut cancel_clicked = false;
            let verb = if prog.is_upload {
                "Uploading"
            } else if prog.is_move {
                "Moving"
            } else {
                "Downloading"
            };
            let cancel_lbl = if prog.is_upload {
                "Cancel Upload"
            } else if prog.is_move {
                "Cancel Move"
            } else {
                "Cancel Download"
            };
            let title_line = if prog.total_files > 1 {
                format!("{} ({} of {})", prog.file_name, prog.file_index, prog.total_files)
            } else {
                prog.file_name.clone()
            };
            let frac = if prog.total_bytes > 0 {
                (prog.bytes as f32 / prog.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pct = (frac * 100.0).round() as u32;
            let speed_str = if prog.speed_bps > 0.0 {
                format_speed_mbps(prog.speed_bps)
            } else {
                "Calculating…".to_string()
            };
            let eta_str = match prog.eta_secs {
                Some(0) => "Almost done".to_string(),
                Some(s) if s < 60 => format!("{s}s left"),
                Some(s) => format!("{}m {}s left", s / 60, s % 60),
                None => String::new(),
            };
            let prog_frame = egui::Frame::new()
                .fill(Color32::from_rgb(22, 22, 25))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 45, 52)))
                .corner_radius(egui::CornerRadius::same(22))
                .inner_margin(egui::Margin::symmetric(24, 18));

            egui::Window::new("transfer_progress_classic")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .frame(prog_frame)
                .fixed_size([304.0, 0.0])
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        // Compact header: filename + subtitle
                        ui.add(
                            egui::Label::new(
                                RichText::new(&title_line)
                                    .size(13.0)
                                    .strong()
                                    .color(Color32::from_rgb(241, 245, 249)),
                            )
                            .truncate(),
                        );
                        let sub = if !prog.dest_label.is_empty() {
                            format!("{verb} to {}", prog.dest_label)
                        } else {
                            verb.to_string()
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(sub)
                                    .size(11.0)
                                    .color(Color32::from_rgb(148, 163, 184)),
                            )
                            .truncate(),
                        );
                        ui.add_space(12.0);

                        // Circular coral-gradient progress ring matching user reference screenshot
                        let ring_size = 204.0_f32;
                        let (ring_rect, _) = ui.allocate_exact_size(
                            Vec2::splat(ring_size),
                            egui::Sense::hover(),
                        );
                        let center = ring_rect.center();
                        let r = ring_size * 0.43;
                        let stroke_w = 12.5_f32;
                        let painter = ui.painter();

                        // Dark subtle background track
                        painter.circle_stroke(
                            center,
                            r,
                            Stroke::new(stroke_w, Color32::from_rgb(42, 42, 47)),
                        );

                        // Rounded gradient progress arc starting at 12 o'clock (-90°)
                        if frac > 0.002 {
                            let steps = ((frac * 96.0).ceil() as usize).max(2);
                            let start_a = -std::f32::consts::FRAC_PI_2;
                            let span = frac * std::f32::consts::TAU;
                            let c_top = Color32::from_rgb(246, 164, 142); // warm coral peach
                            let c_mid = Color32::from_rgb(227, 124, 104); // salmon coral
                            let c_end = Color32::from_rgb(168, 82, 82);   // muted rose
                            let lerp = |a: u8, b: u8, u: f32| -> u8 {
                                (a as f32 + (b as f32 - a as f32) * u).round().clamp(0.0, 255.0) as u8
                            };
                            let arc_col = |u: f32| -> Color32 {
                                if u < 0.5 {
                                    let k = u * 2.0;
                                    Color32::from_rgb(
                                        lerp(c_top.r(), c_mid.r(), k),
                                        lerp(c_top.g(), c_mid.g(), k),
                                        lerp(c_top.b(), c_mid.b(), k),
                                    )
                                } else {
                                    let k = (u - 0.5) * 2.0;
                                    Color32::from_rgb(
                                        lerp(c_mid.r(), c_end.r(), k),
                                        lerp(c_mid.g(), c_end.g(), k),
                                        lerp(c_mid.b(), c_end.b(), k),
                                    )
                                }
                            };
                            // Round cap at start
                            let p_start = egui::pos2(center.x + start_a.cos() * r, center.y + start_a.sin() * r);
                            painter.circle_filled(p_start, stroke_w * 0.5, c_top);
                            for s in 0..steps {
                                let u0 = s as f32 / steps as f32;
                                let u1 = (s + 1) as f32 / steps as f32;
                                let a0 = start_a + u0 * span;
                                let a1 = start_a + u1 * span;
                                let p0 = egui::pos2(center.x + a0.cos() * r, center.y + a0.sin() * r);
                                let p1 = egui::pos2(center.x + a1.cos() * r, center.y + a1.sin() * r);
                                painter.line_segment([p0, p1], Stroke::new(stroke_w, arc_col(u1)));
                            }
                            // Round cap at end
                            let end_a = start_a + span;
                            let p_end = egui::pos2(center.x + end_a.cos() * r, center.y + end_a.sin() * r);
                            painter.circle_filled(p_end, stroke_w * 0.5, arc_col(1.0));
                        }

                        // Centered metrics inside the circle
                        painter.text(
                            center - egui::vec2(0.0, 18.0),
                            egui::Align2::CENTER_CENTER,
                            format!("{pct}%"),
                            egui::FontId::proportional(34.0),
                            Color32::from_rgb(245, 245, 247),
                        );
                        painter.text(
                            center + egui::vec2(0.0, 14.0),
                            egui::Align2::CENTER_CENTER,
                            format!("{} / {}", format_size(prog.bytes), format_size(prog.total_bytes)),
                            egui::FontId::proportional(12.5),
                            Color32::from_rgb(161, 161, 170),
                        );
                        let speed_line = if eta_str.is_empty() {
                            speed_str
                        } else {
                            format!("{speed_str}  •  {eta_str}")
                        };
                        painter.text(
                            center + egui::vec2(0.0, 34.0),
                            egui::Align2::CENTER_CENTER,
                            speed_line,
                            egui::FontId::proportional(11.5),
                            Color32::from_rgb(142, 142, 152),
                        );

                        ui.add_space(12.0);
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(cancel_lbl)
                                        .size(13.5)
                                        .color(Color32::from_rgb(161, 161, 170)),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(egui::CornerRadius::same(10))
                                .min_size(Vec2::new(148.0, 30.0)),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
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

        // 7. Built-in X-Share Image Viewer (zoom, pan, fullscreen, visible dark-styled controls; docs open externally)
        let mut close_img = false;
        let mut toggle_fs_cmd: Option<bool> = None;
        let mut open_ext_url: Option<String> = None;
        if let Some(ref mut iv) = self.image_viewer {
            if let Some(color_img) = iv.pending_image.take() {
                iv.texture = Some(ctx.load_texture(
                    "xshare_img_viewer",
                    color_img,
                    egui::TextureOptions::LINEAR,
                ));
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                if iv.fullscreen {
                    iv.fullscreen = false;
                    toggle_fs_cmd = Some(false);
                } else {
                    close_img = true;
                }
            }

            let screen = ctx.screen_rect();
            let iv_btn = |label: &str| {
                egui::Button::new(RichText::new(label).color(Color32::WHITE).size(12.0).strong())
                    .fill(Color32::from_rgb(30, 41, 59))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(71, 85, 105)))
                    .corner_radius(egui::CornerRadius::same(8))
                    .min_size(Vec2::new(28.0, 28.0))
            };
            egui::Area::new(egui::Id::new("xshare_image_viewer_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let bg_rect = screen;
                    ui.painter().rect_filled(bg_rect, 0.0, Color32::from_rgba_unmultiplied(6, 11, 22, 248));
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(bg_rect), |ui| {
                        // Top bar with guaranteed contrast in BOTH Light and Dark app themes
                        let header_h = 52.0;
                        let footer_h = if iv.fullscreen { 0.0 } else { 40.0 };
                        let pad = if iv.fullscreen { 0.0 } else { 10.0 };
                        let header_rect = egui::Rect::from_min_size(
                            screen.min,
                            Vec2::new(screen.width(), header_h),
                        );
                        ui.painter().rect_filled(
                            header_rect,
                            0.0,
                            Color32::from_rgb(13, 19, 34),
                        );
                        ui.painter().line_segment(
                            [header_rect.left_bottom(), header_rect.right_bottom()],
                            Stroke::new(1.0_f32, Color32::from_rgb(38, 50, 72)),
                        );
                        ui.allocate_new_ui(
                            egui::UiBuilder::new().max_rect(header_rect.shrink2(egui::vec2(14.0, 6.0))),
                            |ui| {
                                ui.horizontal_centered(|ui| {
                                    // Right-aligned controls first so they never get pushed off-screen
                                    let right_w = 340.0_f32.min(screen.width() * 0.58);
                                    let left_w = (header_rect.width() - 28.0 - right_w - 8.0).max(80.0);
                                    ui.allocate_new_ui(
                                        egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                                            ui.cursor().min,
                                            Vec2::new(left_w, 38.0),
                                        )),
                                        |ui| {
                                            ui.vertical(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&iv.name)
                                                            .color(Color32::from_rgb(248, 250, 252))
                                                            .strong()
                                                            .size(13.5),
                                                    )
                                                    .truncate(),
                                                );
                                                let meta = if let Some([w, h]) = iv.dims {
                                                    format!("{w}x{h} • {} • X-Share Viewer", format_size(iv.size))
                                                } else {
                                                    format!("{} • X-Share Viewer", format_size(iv.size))
                                                };
                                                ui.label(
                                                    RichText::new(meta)
                                                        .size(11.0)
                                                        .color(Color32::from_rgb(148, 163, 184)),
                                                );
                                            });
                                        },
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        // Explicit crisp white X button (always visible regardless of Light/Dark app theme)
                                        let (x_rect, x_resp) = ui.allocate_exact_size(Vec2::new(30.0, 30.0), egui::Sense::click());
                                        let x_resp = x_resp
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("Close (Esc)");
                                        let x_bg = if x_resp.hovered() {
                                            Color32::from_rgb(220, 38, 38)
                                        } else {
                                            Color32::from_rgb(30, 41, 59)
                                        };
                                        ui.painter().rect_filled(x_rect, egui::CornerRadius::same(8), x_bg);
                                        ui.painter().rect_stroke(
                                            x_rect,
                                            egui::CornerRadius::same(8),
                                            Stroke::new(1.0_f32, if x_resp.hovered() { Color32::from_rgb(248, 113, 113) } else { Color32::from_rgb(71, 85, 105) }),
                                            egui::StrokeKind::Inside,
                                        );
                                        let xc = x_rect.center();
                                        let d = 5.5_f32;
                                        let xs = Stroke::new(2.0_f32, Color32::WHITE);
                                        ui.painter().line_segment([egui::pos2(xc.x - d, xc.y - d), egui::pos2(xc.x + d, xc.y + d)], xs);
                                        ui.painter().line_segment([egui::pos2(xc.x + d, xc.y - d), egui::pos2(xc.x - d, xc.y + d)], xs);
                                        if x_resp.clicked() {
                                            close_img = true;
                                        }

                                        ui.add_space(4.0);
                                        let fs_lbl = if iv.fullscreen { "Exit Full" } else { "Fullscreen" };
                                        if ui.add(iv_btn(fs_lbl)).clicked() {
                                            iv.fullscreen = !iv.fullscreen;
                                            toggle_fs_cmd = Some(iv.fullscreen);
                                        }
                                        if iv.texture.is_some() {
                                            if ui.add(iv_btn("Reset")).clicked() {
                                                iv.zoom = 1.0;
                                                iv.pan = Vec2::ZERO;
                                            }
                                            if ui.add(iv_btn("+")).on_hover_text("Zoom in").clicked() {
                                                iv.zoom = (iv.zoom * 1.25).clamp(0.25, 8.0);
                                            }
                                            ui.label(
                                                RichText::new(format!("{}%", (iv.zoom * 100.0).round() as i32))
                                                    .color(Color32::from_rgb(226, 232, 240))
                                                    .monospace()
                                                    .size(11.5),
                                            );
                                            if ui.add(iv_btn("-")).on_hover_text("Zoom out").clicked() {
                                                iv.zoom = (iv.zoom / 1.25).clamp(0.25, 8.0);
                                                if iv.zoom <= 1.01 {
                                                    iv.pan = Vec2::ZERO;
                                                }
                                            }
                                        }
                                    });
                                });
                            },
                        );

                        // Main canvas
                        let canvas_h = (screen.height() - header_h - footer_h - pad).max(120.0);
                        let (canvas_rect, canvas_resp) = ui.allocate_exact_size(
                            Vec2::new(screen.width(), canvas_h),
                            egui::Sense::click_and_drag(),
                        );

                        if iv.texture.is_some() {
                            if canvas_resp.hovered() {
                                let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                                if scroll_y.abs() > 0.5 {
                                    let factor = (1.0 + scroll_y * 0.0025).clamp(0.8, 1.25);
                                    iv.zoom = (iv.zoom * factor).clamp(0.25, 8.0);
                                    if iv.zoom <= 1.01 {
                                        iv.pan = Vec2::ZERO;
                                    }
                                }
                            }
                            if canvas_resp.dragged() && iv.zoom > 1.01 {
                                iv.pan += canvas_resp.drag_delta();
                            }
                            if canvas_resp.double_clicked() {
                                if iv.zoom > 1.2 {
                                    iv.zoom = 1.0;
                                    iv.pan = Vec2::ZERO;
                                } else {
                                    iv.zoom = 2.0;
                                }
                            }
                        }

                        if let Some(ref tex) = iv.texture {
                            let tex_size = tex.size_vec2();
                            let pad_in = if iv.fullscreen { 0.0 } else { 24.0 };
                            let avail_w = (canvas_rect.width() - pad_in).max(32.0);
                            let avail_h = (canvas_rect.height() - pad_in).max(32.0);
                            let fit_scale = (avail_w / tex_size.x.max(1.0))
                                .min(avail_h / tex_size.y.max(1.0))
                                .min(1.0);
                            let draw_size = tex_size * (fit_scale * iv.zoom);
                            let center = canvas_rect.center() + iv.pan;
                            let img_rect = egui::Rect::from_center_size(center, draw_size);
                            ui.painter().with_clip_rect(canvas_rect).image(
                                tex.id(),
                                img_rect,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else if iv.loading {
                            ui.painter().text(
                                canvas_rect.center() + egui::vec2(0.0, 26.0),
                                egui::Align2::CENTER_CENTER,
                                "Loading image…",
                                egui::FontId::proportional(14.0),
                                Color32::from_rgb(203, 213, 225),
                            );
                            let spinner_rect = egui::Rect::from_center_size(
                                canvas_rect.center() - egui::vec2(0.0, 10.0),
                                Vec2::splat(32.0),
                            );
                            ui.put(spinner_rect, egui::Spinner::new().size(28.0).color(Color32::WHITE));
                        } else if let Some(ref err) = iv.error {
                            let box_rect = egui::Rect::from_center_size(canvas_rect.center(), Vec2::new(420.0, 120.0));
                            ui.allocate_new_ui(egui::UiBuilder::new().max_rect(box_rect), |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(err)
                                            .color(Color32::from_rgb(252, 165, 165))
                                            .size(13.0),
                                    );
                                    ui.add_space(10.0);
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new("Open Externally").color(Color32::WHITE))
                                                .fill(Color32::from_rgb(37, 99, 235)),
                                        )
                                        .clicked()
                                    {
                                        open_ext_url = Some(iv.url.clone());
                                    }
                                });
                            });
                        }

                        if !iv.fullscreen {
                            ui.allocate_new_ui(
                                egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(
                                    egui::pos2(screen.left(), screen.bottom() - footer_h),
                                    screen.max,
                                )),
                                |ui| {
                                    ui.centered_and_justified(|ui| {
                                        ui.label(
                                            RichText::new("Scroll to zoom • Double-click 1×/2× • Drag to pan • Esc to close")
                                                .size(11.0)
                                                .color(Color32::from_rgb(148, 163, 184)),
                                        );
                                    });
                                },
                            );
                        }
                    });
                });
        }
        if let Some(fs) = toggle_fs_cmd {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fs));
        }
        if let Some(url) = open_ext_url {
            std::thread::spawn(move || {
                let _ = open::that(&url);
            });
        }
        if close_img {
            if self.image_viewer.as_ref().is_some_and(|v| v.fullscreen) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            self.image_viewer = None;
        }
    }
}

impl eframe::App for XShareApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dark = resolve_dark_mode(ctx, self.settings.theme);
        if self.applied_dark != Some(dark) {
            apply_modern_theme(ctx, dark);
            self.applied_dark = Some(dark);
        }

        self.poll_background();
        self.drain_messages();
        // Auto-hide the green status banner (e.g. "Playing ...", "Downloaded ...") after 3 seconds.
        if self.status_note != self.status_note_last {
            self.status_note_last = self.status_note.clone();
            self.status_note_set_at = self
                .status_note
                .as_ref()
                .map(|_| std::time::Instant::now());
        }
        if let Some(t) = self.status_note_set_at {
            let elapsed = t.elapsed();
            if elapsed >= std::time::Duration::from_secs(3) {
                self.status_note = None;
                self.status_note_last = None;
                self.status_note_set_at = None;
            } else {
                let rem = std::time::Duration::from_secs(3).saturating_sub(elapsed);
                ctx.request_repaint_after(rem.min(std::time::Duration::from_millis(200)));
            }
        }
        let connected_explorer = self.is_explorer_connected();
        let animating = matches!(self.view, ActiveView::Home | ActiveView::Browse | ActiveView::Share)
            || self.active_cancel.is_some();
        ctx.request_repaint_after(std::time::Duration::from_millis(if animating { 20 } else { 150 }));

        self.render_menu_drawer(ctx);

        let panel_frame = egui::Frame::new()
            .fill(canvas_bg(dark))
            .inner_margin(egui::Margin::symmetric(20, 14));

        egui::CentralPanel::default().frame(panel_frame).show(ctx, |ui| {
            self.render_top_bar(ui);
            ui.add_space(6.0);
            ui.separator();
            if self.view != ActiveView::Home && !connected_explorer {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let back_btn = egui::Button::new(
                        RichText::new("< Back")
                            .size(13.5)
                            .strong()
                            .color(Color32::from_rgb(37, 99, 235)),
                    )
                    .fill(Color32::from_rgba_unmultiplied(37, 99, 235, if dark { 38 } else { 20 }))
                    .stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(99))
                    .min_size(Vec2::new(78.0, 30.0));
                    if ui.add(back_btn).on_hover_text("Go back").clicked() {
                        self.navigate_back();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let tips_fg = if self.show_tips {
                            Color32::from_rgb(2, 132, 199)
                        } else {
                            muted_text(dark)
                        };
                        let tips_bg = if self.show_tips {
                            Color32::from_rgba_unmultiplied(2, 132, 199, if dark { 52 } else { 28 })
                        } else {
                            Color32::TRANSPARENT
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Tips").size(12.5).strong().color(tips_fg))
                                    .fill(tips_bg)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(egui::CornerRadius::same(99))
                                    .min_size(Vec2::new(72.0, 28.0)),
                            )
                            .clicked()
                        {
                            self.show_tips = !self.show_tips;
                        }
                        if self.view == ActiveView::Share && self.share_running {
                            ui.add_space(8.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Stop Server")
                                            .size(12.5)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(225, 29, 72))
                                    .stroke(Stroke::NONE)
                                    .corner_radius(egui::CornerRadius::same(99))
                                    .min_size(Vec2::new(108.0, 28.0)),
                                )
                                .clicked()
                            {
                                self.stop_share_server();
                            }
                        }
                    });
                });
            }
            ui.add_space(4.0);
            if !connected_explorer {
                self.render_section_tips(ui);
            }

            let is_dark = ui.visuals().dark_mode;
            if let Some(err) = self.error_banner.clone() {
                let (fg, bg, border) = if is_dark {
                    (
                        Color32::from_rgb(252, 165, 165),
                        Color32::from_rgb(69, 10, 10),
                        Color32::from_rgb(153, 27, 27),
                    )
                } else {
                    (
                        Color32::from_rgb(185, 28, 28),
                        Color32::from_rgb(254, 242, 242),
                        Color32::from_rgb(252, 165, 165),
                    )
                };
                if render_status_banner(ui, "err_banner_x", &err, fg, bg, border) {
                    self.error_banner = None;
                }
            }
            if let Some(note) = self.status_note.clone() {
                let (fg, bg, border) = if is_dark {
                    (
                        Color32::from_rgb(110, 231, 183),
                        Color32::from_rgb(6, 78, 59),
                        Color32::from_rgb(5, 150, 105),
                    )
                } else {
                    (
                        Color32::from_rgb(4, 120, 87),
                        Color32::from_rgb(236, 253, 245),
                        Color32::from_rgb(167, 243, 208),
                    )
                };
                if render_status_banner(ui, "note_banner_x", &note, fg, bg, border) {
                    self.status_note = None;
                    self.status_note_last = None;
                    self.status_note_set_at = None;
                }
            }

            match self.view {
                ActiveView::Home => self.render_home(ui),
                ActiveView::Browse => {
                    if connected_explorer {
                        self.render_explorer(ctx, ui);
                    } else {
                        self.render_browse_login(ui);
                    }
                }
                ActiveView::Share => self.render_share_panel(ui),
                ActiveView::History => self.render_history(ui),
                ActiveView::Settings => self.render_settings(ui),
                ActiveView::Privacy => self.render_privacy(ui),
            }
        });

        self.render_modals(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.share_running {
            self.share_ble_gen.fetch_add(1, Ordering::AcqRel);
            stop_ble_host_advertising();
            android_server::stop_server();
        }
    }
}

fn list_local_subfolders(dir: &std::path::Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(name) = entry.file_name().to_str() {
                if !name.starts_with('.') {
                    out.push((name.to_string(), p));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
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
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 5 && args[1] == "--xshare-player" {
        let icon = decode_rgba_png(XSHARE_ICON_PNG).map(|(w, h, rgba)| (rgba, w, h));
        media_player::run_player_window(&args[2], &args[3], &args[4], icon);
        return Ok(());
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("X-Share")
        .with_inner_size([1040.0, 700.0])
        .with_min_inner_size([680.0, 480.0])
        .with_drag_and_drop(true);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "X-Share",
        options,
        Box::new(|cc| Ok(Box::new(XShareApp::new(cc)))),
    )
}
