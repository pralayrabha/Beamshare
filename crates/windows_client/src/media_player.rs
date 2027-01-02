use std::process::Command;

use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Fullscreen, Icon, WindowBuilder};
use wry::WebViewBuilder;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Image,
    External,
}

/// Classifies a filename into built-in X-Share media playback vs external system app.
/// Documents (PDF, DOC, DOCX, TXT, XLS, PPT, etc.) always return `External`.
pub fn classify_media_kind(file_name: &str) -> MediaKind {
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "3gp" | "3g2" | "ts" | "m2ts"
        | "mts" | "flv" | "f4v" | "wmv" | "asf" | "mpg" | "mpeg" | "ogv" | "vob" | "divx" => {
            MediaKind::Video
        }
        "mp3" | "wav" | "ogg" | "oga" | "flac" | "m4a" | "aac" | "opus" | "wma" | "amr"
        | "aiff" | "aif" | "mid" | "midi" | "mka" | "ac3" | "weba" => MediaKind::Audio,
        "jpg" | "jpeg" | "jpe" | "png" | "gif" | "webp" | "bmp" | "ico" | "tif" | "tiff" => {
            MediaKind::Image
        }
        _ => MediaKind::External,
    }
}

/// Spawns X-Share's built-in video/audio player window as a separate lightweight window process
/// so the main file explorer stays 100% responsive and closing the player never affects transfers.
/// Falls back to `open::that(url)` only if spawning the player fails.
pub fn spawn_player_window(kind: MediaKind, title: &str, url: &str) {
    let kind_str = match kind {
        MediaKind::Audio => "audio",
        _ => "video",
    };
    let spawned = std::env::current_exe().ok().and_then(|exe| {
        Command::new(exe)
            .args(["--xshare-player", kind_str, title, url])
            .spawn()
            .ok()
    });
    if spawned.is_none() {
        let _ = open::that(url);
    }
}

enum PlayerEvent {
    ToggleFullscreen,
    ExitFullscreen,
    OpenExternal,
    Close,
}

fn json_safe(s: &str) -> String {
    serde_json::to_string(s)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace("</", "<\\/")
}

fn build_player_html(kind: &str, title: &str, url: &str) -> String {
    let title_js = json_safe(title);
    let url_js = json_safe(url);
    let kind_js = json_safe(kind);

    let tpl = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>X-Share Player</title>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; user-select: none; }
  html, body {
    width: 100%; height: 100%;
    background: #060b16; color: #f8fafc;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
    overflow: hidden;
  }
  .root {
    position: relative; width: 100%; height: 100%;
    display: flex; flex-direction: column; align-items: center; justify-content: center;
    background: radial-gradient(circle at 50% 20%, #111c36 0%, #060b16 70%);
  }
  /* Video stage defaults strictly to 16:9 aspect ratio in windowed mode */
  .video-shell {
    position: relative; width: 100%; height: 100%;
    display: flex; align-items: center; justify-content: center;
    background: #000;
  }
  .video-frame {
    position: relative;
    width: min(100vw, calc(100vh * 16 / 9));
    aspect-ratio: 16 / 9;
    max-height: 100vh;
    background: #000;
    display: flex; align-items: center; justify-content: center;
    overflow: hidden;
  }
  body.fs .video-frame {
    width: 100vw; height: 100vh; max-height: 100vh; aspect-ratio: auto;
  }
  video {
    width: 100%; height: 100%; background: #000;
    object-fit: contain;
  }
  video.mode-fill { object-fit: cover; }
  video.mode-stretch { object-fit: fill; }

  .top-bar {
    position: fixed; top: 0; left: 0; right: 0;
    display: flex; align-items: center; justify-content: space-between;
    padding: 12px 16px;
    background: linear-gradient(180deg, rgba(6,11,22,0.88) 0%, rgba(6,11,22,0) 100%);
    transition: opacity 0.22s ease;
    z-index: 10;
  }
  .top-title { min-width: 0; padding-right: 12px; }
  .top-title h1 {
    font-size: 14px; font-weight: 700; white-space: nowrap;
    overflow: hidden; text-overflow: ellipsis;
  }
  .top-title p { font-size: 11px; color: #94a3b8; margin-top: 2px; }

  .controls {
    position: fixed; left: 0; right: 0; bottom: 0;
    padding: 18px 16px 12px;
    background: linear-gradient(0deg, rgba(6,11,22,0.92) 0%, rgba(6,11,22,0.55) 60%, rgba(6,11,22,0) 100%);
    transition: opacity 0.22s ease;
    z-index: 10;
  }
  body.idle .top-bar, body.idle .controls { opacity: 0; pointer-events: none; }
  body.idle .video-shell { cursor: none; }

  .seek-wrap {
    position: relative; width: 100%; height: 18px;
    display: flex; align-items: center; cursor: pointer;
  }
  .seek-track {
    position: relative; width: 100%; height: 5px;
    background: rgba(255,255,255,0.22); border-radius: 999px; overflow: hidden;
  }
  .seek-wrap:hover .seek-track { height: 7px; }
  .seek-buf { position: absolute; left: 0; top: 0; bottom: 0; background: rgba(255,255,255,0.34); width: 0%; }
  .seek-fill { position: absolute; left: 0; top: 0; bottom: 0; background: #ef4444; width: 0%; }
  .seek-range {
    position: absolute; inset: 0; width: 100%; opacity: 0; cursor: pointer;
  }

  .bar-row {
    display: flex; align-items: center; justify-content: space-between;
    margin-top: 6px; gap: 8px;
  }
  .grp { display: flex; align-items: center; gap: 6px; }
  button.ico {
    width: 34px; height: 34px; border: none; border-radius: 999px;
    background: transparent; color: #f8fafc;
    display: inline-flex; align-items: center; justify-content: center;
    cursor: pointer; transition: background 0.14s ease, transform 0.1s ease;
  }
  button.ico:hover { background: rgba(255,255,255,0.14); }
  button.ico:active { transform: scale(0.92); }
  button.ico.primary { background: #dc2626; width: 38px; height: 38px; }
  button.ico.primary:hover { background: #ef4444; }
  button.pill {
    border: 1px solid rgba(255,255,255,0.18); background: rgba(15,23,42,0.72);
    color: #e2e8f0; border-radius: 999px; padding: 5px 10px;
    font-size: 11px; font-weight: 600; cursor: pointer;
  }
  button.pill:hover { background: rgba(255,255,255,0.16); }
  button.pill.active { border-color: #f472b6; color: #f9a8d4; }
  .time { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 12px; color: #e2e8f0; margin-left: 4px; }
  .vol-range { width: 76px; accent-color: #ef4444; cursor: pointer; }

  .spinner {
    position: absolute; width: 46px; height: 46px;
    border: 3px solid rgba(255,255,255,0.2); border-top-color: #ef4444;
    border-radius: 50%; animation: spin 0.8s linear infinite;
    z-index: 5; pointer-events: none;
  }
  .spinner.hidden { display: none; }
  @keyframes spin { to { transform: rotate(360deg); } }

  .error-box {
    position: fixed; inset: 0; display: none;
    flex-direction: column; align-items: center; justify-content: center;
    background: rgba(6,11,22,0.9); z-index: 30; gap: 12px; padding: 24px; text-align: center;
  }
  .error-box.show { display: flex; }
  .error-box p { color: #cbd5e1; font-size: 13px; max-width: 460px; line-height: 1.5; }
  .btn-ext {
    background: #2563eb; color: #fff; border: none; border-radius: 999px;
    padding: 9px 18px; font-size: 13px; font-weight: 600; cursor: pointer;
  }
  .btn-ext:hover { background: #3b82f6; }

  /* Audio card layout */
  .audio-card {
    width: min(480px, 92vw); padding: 28px 24px 22px;
    background: rgba(15,23,42,0.92); border: 1px solid rgba(255,255,255,0.1);
    border-radius: 24px; display: flex; flex-direction: column; align-items: center; gap: 16px;
    box-shadow: 0 24px 60px rgba(0,0,0,0.45);
  }
  .audio-art {
    width: 118px; height: 118px; border-radius: 26px;
    background: linear-gradient(135deg, #4c1d95 0%, #db2777 100%);
    display: flex; align-items: flex-end; justify-content: center; gap: 7px; padding-bottom: 34px;
  }
  .eq-bar {
    width: 9px; height: 18px; background: #fff; border-radius: 5px;
    animation: eq 0.9s ease-in-out infinite alternate;
  }
  .eq-bar:nth-child(2) { animation-delay: 0.15s; height: 30px; }
  .eq-bar:nth-child(3) { animation-delay: 0.3s; height: 42px; }
  .eq-bar:nth-child(4) { animation-delay: 0.45s; height: 26px; }
  .eq-bar:nth-child(5) { animation-delay: 0.6s; height: 20px; }
  body.paused .eq-bar { animation-play-state: paused; height: 14px; opacity: 0.7; }
  @keyframes eq { from { transform: scaleY(0.35); } to { transform: scaleY(1.0); } }
  .audio-title { font-size: 16px; font-weight: 700; text-align: center; word-break: break-word; }
  .audio-sub { font-size: 11px; color: #f472b6; margin-top: -10px; }
  .audio-controls { width: 100%; }
  .audio-seek .seek-fill { background: #ec4899; }
  .audio-btns { display: flex; align-items: center; justify-content: center; gap: 14px; margin-top: 10px; }
  .audio-btns button.ico.primary { background: #db2777; width: 52px; height: 52px; }
  .audio-btns button.ico.primary:hover { background: #ec4899; }
  .audio-meta { display: flex; justify-content: space-between; font-size: 11px; color: #94a3b8; font-family: ui-monospace, monospace; margin-top: 4px; }
  .audio-foot { width: 100%; display: flex; align-items: center; justify-content: space-between; margin-top: 4px; }
</style>
</head>
<body class="paused">
<div class="root" id="root"></div>
<div class="error-box" id="errBox">
  <h2 style="font-size:17px;">Unable to play this format inline</h2>
  <p id="errMsg">This file's codec isn't supported by the system WebView decoder. You can open it directly in your default media player (no download copy).</p>
  <button class="btn-ext" id="errExtBtn">Open Externally</button>
</div>
<script>
const KIND = __KIND__;
const TITLE = __TITLE__;
const URL_SRC = __URL__;
document.title = TITLE + " — X-Share Player";

function sendIpc(msg) {
  try {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(msg);
    }
  } catch (_) {}
}
function fmt(sec) {
  if (!isFinite(sec) || sec < 0) return "0:00";
  const s = Math.floor(sec), h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), r = s % 60;
  return h > 0 ? `${h}:${String(m).padStart(2,"0")}:${String(r).padStart(2,"0")}` : `${m}:${String(r).padStart(2,"0")}`;
}
const SVG_PLAY = `<svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor"><path d="M8 5v14l11-7z"/></svg>`;
const SVG_PAUSE = `<svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor"><path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z"/></svg>`;
const SVG_BACK10 = `<svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor"><path d="M11 18V6l-8.5 6 8.5 6zm.5-6l8.5 6V6l-8.5 6z"/></svg>`;
const SVG_FWD10 = `<svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor"><path d="M4 18l8.5-6L4 6v12zm9-12v12l8.5-6L13 6z"/></svg>`;
const SVG_VOL = `<svg width="19" height="19" viewBox="0 0 24 24" fill="currentColor"><path d="M3 9v6h4l5 5V4L7 9H3zm13.5 3A4.5 4.5 0 0 0 14 7.97v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z"/></svg>`;
const SVG_MUTE = `<svg width="19" height="19" viewBox="0 0 24 24" fill="currentColor"><path d="M16.5 12A4.5 4.5 0 0 0 14 7.97v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51A8.796 8.796 0 0 0 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06a8.99 8.99 0 0 0 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z"/></svg>`;
const SVG_FS = `<svg width="19" height="19" viewBox="0 0 24 24" fill="currentColor"><path d="M7 14H5v5h5v-2H7v-3zm-2-4h2V7h3V5H5v5zm12 7h-3v2h5v-5h-2v3zM14 5v2h3v3h2V5h-5z"/></svg>`;
const SVG_FS_EXIT = `<svg width="19" height="19" viewBox="0 0 24 24" fill="currentColor"><path d="M5 16h3v3h2v-5H5v2zm3-8H5v2h5V5H8v3zm6 11h2v-3h3v-2h-5v5zm2-11V5h-2v5h5V8h-3z"/></svg>`;
const SVG_CLOSE = `<svg width="20" height="20" viewBox="0 0 24 24" fill="currentColor"><path d="M19 6.41L17.59 5 12 10.59 6.41 5 5 6.41 10.59 12 5 17.59 6.41 19 12 13.41 17.59 19 19 17.59 13.41 12z"/></svg>`;

document.getElementById("errExtBtn").onclick = () => sendIpc("open_external");
function showErr(text) {
  if (text) document.getElementById("errMsg").textContent = text;
  document.getElementById("errBox").classList.add("show");
}

const speeds = [0.75, 1, 1.25, 1.5, 2];
let speedIdx = 1;
let isFs = false;

const root = document.getElementById("root");
if (KIND === "audio") {
  root.innerHTML = `
    <div class="top-bar">
      <div class="top-title"><h1>X-Share Music</h1><p>Zero-copy stream</p></div>
      <button class="ico" id="closeBtn" title="Close">${SVG_CLOSE}</button>
    </div>
    <div class="audio-card">
      <div class="audio-art">
        <div class="eq-bar"></div><div class="eq-bar"></div><div class="eq-bar"></div><div class="eq-bar"></div><div class="eq-bar"></div>
      </div>
      <div class="audio-title" id="aTitle"></div>
      <div class="audio-sub">Streaming directly • No download copy</div>
      <div class="audio-controls audio-seek">
        <div class="seek-wrap">
          <div class="seek-track"><div class="seek-buf" id="sBuf"></div><div class="seek-fill" id="sFill"></div></div>
          <input class="seek-range" id="sRange" type="range" min="0" max="1000" value="0" />
        </div>
        <div class="audio-meta"><span id="tCur">0:00</span><span id="tDur">0:00</span></div>
        <div class="audio-btns">
          <button class="pill" id="loopBtn">Loop Off</button>
          <button class="ico" id="backBtn" title="Back 10s">${SVG_BACK10}</button>
          <button class="ico primary" id="playBtn" title="Play/Pause">${SVG_PLAY}</button>
          <button class="ico" id="fwdBtn" title="Forward 10s">${SVG_FWD10}</button>
          <button class="ico" id="muteBtn" title="Mute">${SVG_VOL}</button>
        </div>
      </div>
      <div class="audio-foot">
        <div class="grp"><input class="vol-range" id="volRange" type="range" min="0" max="1" step="0.02" value="1" /></div>
        <button class="pill" id="spdBtn">1×</button>
      </div>
    </div>
    <audio id="media" autoplay preload="auto"></audio>
  `;
  document.getElementById("aTitle").textContent = TITLE;
} else {
  root.innerHTML = `
    <div class="top-bar">
      <div class="top-title"><h1 id="vTitle"></h1><p>X-Share Player • 16:9 • Zero-copy live stream</p></div>
      <button class="ico" id="closeBtn" title="Close">${SVG_CLOSE}</button>
    </div>
    <div class="video-shell" id="shell">
      <div class="video-frame">
        <video id="media" autoplay playsinline preload="auto"></video>
        <div class="spinner" id="spin"></div>
      </div>
    </div>
    <div class="controls">
      <div class="seek-wrap">
        <div class="seek-track"><div class="seek-buf" id="sBuf"></div><div class="seek-fill" id="sFill"></div></div>
        <input class="seek-range" id="sRange" type="range" min="0" max="1000" value="0" />
      </div>
      <div class="bar-row">
        <div class="grp">
          <button class="ico primary" id="playBtn" title="Play/Pause (Space)">${SVG_PLAY}</button>
          <button class="ico" id="backBtn" title="Back 10s (←)">${SVG_BACK10}</button>
          <button class="ico" id="fwdBtn" title="Forward 10s (→)">${SVG_FWD10}</button>
          <button class="ico" id="muteBtn" title="Mute (M)">${SVG_VOL}</button>
          <input class="vol-range" id="volRange" type="range" min="0" max="1" step="0.02" value="1" />
          <span class="time"><span id="tCur">0:00</span> / <span id="tDur">0:00</span></span>
        </div>
        <div class="grp">
          <button class="pill" id="spdBtn">1×</button>
          <button class="pill" id="fitBtn">16:9 Fit</button>
          <button class="ico" id="fsBtn" title="Fullscreen (F)">${SVG_FS}</button>
        </div>
      </div>
    </div>
  `;
  document.getElementById("vTitle").textContent = TITLE;
}

const media = document.getElementById("media");
const playBtn = document.getElementById("playBtn");
const muteBtn = document.getElementById("muteBtn");
const volRange = document.getElementById("volRange");
const sRange = document.getElementById("sRange");
const sFill = document.getElementById("sFill");
const sBuf = document.getElementById("sBuf");
const tCur = document.getElementById("tCur");
const tDur = document.getElementById("tDur");
const spdBtn = document.getElementById("spdBtn");
const spin = document.getElementById("spin");
const fsBtn = document.getElementById("fsBtn");
const fitBtn = document.getElementById("fitBtn");
const loopBtn = document.getElementById("loopBtn");

let scrubbing = false;
let idleTimer = null;
function wake() {
  document.body.classList.remove("idle");
  if (idleTimer) clearTimeout(idleTimer);
  if (KIND === "video" && !media.paused && !media.ended) {
    idleTimer = setTimeout(() => document.body.classList.add("idle"), 2800);
  }
}

document.getElementById("closeBtn").onclick = () => sendIpc("close");
playBtn.onclick = () => togglePlay();
document.getElementById("backBtn").onclick = () => { media.currentTime = Math.max(0, (media.currentTime || 0) - 10); wake(); };
document.getElementById("fwdBtn").onclick = () => { const d = isFinite(media.duration) ? media.duration : 1e9; media.currentTime = Math.min(d, (media.currentTime || 0) + 10); wake(); };
muteBtn.onclick = () => { media.muted = !media.muted; muteBtn.innerHTML = media.muted ? SVG_MUTE : SVG_VOL; wake(); };
volRange.oninput = () => { media.volume = parseFloat(volRange.value); media.muted = media.volume === 0; muteBtn.innerHTML = media.muted ? SVG_MUTE : SVG_VOL; wake(); };
spdBtn.onclick = () => { speedIdx = (speedIdx + 1) % speeds.length; media.playbackRate = speeds[speedIdx]; spdBtn.textContent = speeds[speedIdx] + "×"; wake(); };

if (loopBtn) {
  loopBtn.onclick = () => {
    media.loop = !media.loop;
    loopBtn.textContent = media.loop ? "Loop On" : "Loop Off";
    loopBtn.classList.toggle("active", media.loop);
  };
}
if (fitBtn) {
  const modes = [
    { cls: "", label: "16:9 Fit" },
    { cls: "mode-fill", label: "Fill" },
    { cls: "mode-stretch", label: "Stretch" },
  ];
  let mIdx = 0;
  fitBtn.onclick = () => {
    mIdx = (mIdx + 1) % modes.length;
    media.className = modes[mIdx].cls;
    fitBtn.textContent = modes[mIdx].label;
    wake();
  };
}
if (fsBtn) {
  fsBtn.onclick = () => { sendIpc("toggle_fullscreen"); wake(); };
}
window.__xshareSetFullscreen = (fs) => {
  isFs = !!fs;
  document.body.classList.toggle("fs", isFs);
  if (fsBtn) fsBtn.innerHTML = isFs ? SVG_FS_EXIT : SVG_FS;
};

function togglePlay() {
  if (media.paused || media.ended) {
    media.play().catch(() => {});
  } else {
    media.pause();
  }
  wake();
}

if (KIND === "video") {
  const shell = document.getElementById("shell");
  shell.addEventListener("click", (e) => { if (e.target === media || e.target === shell) togglePlay(); });
  shell.addEventListener("dblclick", () => sendIpc("toggle_fullscreen"));
  document.addEventListener("mousemove", wake);
}

sRange.addEventListener("input", () => {
  scrubbing = true;
  const pct = parseFloat(sRange.value) / 1000;
  sFill.style.width = (pct * 100) + "%";
  if (isFinite(media.duration) && media.duration > 0) {
    tCur.textContent = fmt(pct * media.duration);
  }
  wake();
});
sRange.addEventListener("change", () => {
  if (isFinite(media.duration) && media.duration > 0) {
    media.currentTime = (parseFloat(sRange.value) / 1000) * media.duration;
  }
  scrubbing = false;
  wake();
});

media.addEventListener("play", () => { playBtn.innerHTML = SVG_PAUSE; document.body.classList.remove("paused"); wake(); });
media.addEventListener("pause", () => { playBtn.innerHTML = SVG_PLAY; document.body.classList.add("paused"); document.body.classList.remove("idle"); });
media.addEventListener("ended", () => { playBtn.innerHTML = SVG_PLAY; document.body.classList.add("paused"); document.body.classList.remove("idle"); });
media.addEventListener("waiting", () => { if (spin) spin.classList.remove("hidden"); });
media.addEventListener("canplay", () => { if (spin) spin.classList.add("hidden"); });
media.addEventListener("playing", () => { if (spin) spin.classList.add("hidden"); });
media.addEventListener("loadedmetadata", () => { if (isFinite(media.duration)) tDur.textContent = fmt(media.duration); });
media.addEventListener("timeupdate", () => {
  const d = media.duration;
  if (isFinite(d) && d > 0) {
    if (!scrubbing) {
      const pct = Math.max(0, Math.min(1, media.currentTime / d));
      sRange.value = String(Math.round(pct * 1000));
      sFill.style.width = (pct * 100) + "%";
      tCur.textContent = fmt(media.currentTime);
    }
    tDur.textContent = fmt(d);
    if (media.buffered && media.buffered.length > 0) {
      const end = media.buffered.end(media.buffered.length - 1);
      sBuf.style.width = Math.min(100, (end / d) * 100) + "%";
    }
  }
});
media.addEventListener("error", () => {
  if (spin) spin.classList.add("hidden");
  showErr("This media codec cannot play inside the built-in WebView decoder. Click Open Externally to stream it directly in your default player without downloading.");
});

document.addEventListener("keydown", (e) => {
  if (e.code === "Space" || e.key === "k" || e.key === "K") { e.preventDefault(); togglePlay(); }
  else if (e.key === "ArrowLeft") { e.preventDefault(); media.currentTime = Math.max(0, (media.currentTime || 0) - 10); wake(); }
  else if (e.key === "ArrowRight") { e.preventDefault(); const d = isFinite(media.duration) ? media.duration : 1e9; media.currentTime = Math.min(d, (media.currentTime || 0) + 10); wake(); }
  else if ((e.key === "f" || e.key === "F") && KIND === "video") { sendIpc("toggle_fullscreen"); wake(); }
  else if (e.key === "m" || e.key === "M") { media.muted = !media.muted; muteBtn.innerHTML = media.muted ? SVG_MUTE : SVG_VOL; wake(); }
  else if (e.key === "Escape") { if (isFs) sendIpc("exit_fullscreen"); else sendIpc("close"); }
});

media.src = URL_SRC;
media.play().catch(() => {});
</script>
</body>
</html>
"##;

    tpl.replace("__KIND__", &kind_js)
        .replace("__TITLE__", &title_js)
        .replace("__URL__", &url_js)
}

pub fn run_player_window(kind: &str, title: &str, url: &str, icon_rgba: Option<(Vec<u8>, u32, u32)>) {
    let event_loop = EventLoopBuilder::<PlayerEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let (init_w, init_h) = if kind == "audio" {
        (560.0, 440.0)
    } else {
        (960.0, 540.0) // Exact 16:9 default window
    };

    let mut wb = WindowBuilder::new()
        .with_title(format!("{title} — X-Share Player"))
        .with_inner_size(LogicalSize::new(init_w, init_h))
        .with_min_inner_size(LogicalSize::new(420.0, 260.0));

    if let Some((rgba, w, h)) = icon_rgba {
        if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
            wb = wb.with_window_icon(Some(icon));
        }
    }

    let window = match wb.build(&event_loop) {
        Ok(w) => w,
        Err(_) => {
            let _ = open::that(url);
            return;
        }
    };

    let html = build_player_html(kind, title, url);
    let ipc_proxy = proxy.clone();
    let builder = WebViewBuilder::new()
        .with_html(html)
        .with_background_color((6, 11, 22, 255))
        .with_autoplay(true)
        .with_ipc_handler(move |req| match req.body().as_str() {
            "toggle_fullscreen" => {
                let _ = ipc_proxy.send_event(PlayerEvent::ToggleFullscreen);
            }
            "exit_fullscreen" => {
                let _ = ipc_proxy.send_event(PlayerEvent::ExitFullscreen);
            }
            "open_external" => {
                let _ = ipc_proxy.send_event(PlayerEvent::OpenExternal);
            }
            "close" => {
                let _ = ipc_proxy.send_event(PlayerEvent::Close);
            }
            _ => {}
        });

    #[cfg(target_os = "linux")]
    let webview_res = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        match window.default_vbox() {
            Some(vbox) => builder.build_gtk(vbox),
            None => builder.build(&window),
        }
    };
    #[cfg(not(target_os = "linux"))]
    let webview_res = builder.build(&window);

    let webview = match webview_res {
        Ok(wv) => wv,
        Err(_) => {
            let _ = open::that(url);
            return;
        }
    };

    let ext_url = url.to_string();
    let mut is_fullscreen = false;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(PlayerEvent::ToggleFullscreen) => {
                is_fullscreen = !is_fullscreen;
                window.set_fullscreen(if is_fullscreen {
                    Some(Fullscreen::Borderless(None))
                } else {
                    None
                });
                let js = format!("window.__xshareSetFullscreen({});", is_fullscreen);
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(PlayerEvent::ExitFullscreen) => {
                if is_fullscreen {
                    is_fullscreen = false;
                    window.set_fullscreen(None);
                    let _ = webview.evaluate_script("window.__xshareSetFullscreen(false);");
                }
            }
            Event::UserEvent(PlayerEvent::OpenExternal) => {
                let _ = open::that(&ext_url);
            }
            Event::UserEvent(PlayerEvent::Close)
            | Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
