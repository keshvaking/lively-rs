<p align="center">
  <img src="assets/logo.png" alt="Lively RS logo" width="128" height="128" />
</p>

<h1 align="center">Lively RS</h1>

<p align="center">
  An ultra-lightweight, open-source live wallpaper engine for Windows 10/11 written in Rust.<br />
  Uses native <b>Windows Media Foundation + Direct3D 11</b> instead of <code>mpv</code> / .NET / WebView2 to drastically reduce RAM usage.
</p>

<p align="center">
  <a href="https://github.com/keshvaking/lively-rs/releases/latest"><strong>Download Installer</strong></a> ·
  <a href="#features">Features</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#cli-usage">CLI Usage</a> ·
  <a href="#build-from-source">Build</a>
</p>

---

## Features

- **Low-RAM Native Video Engine (`lively-player`):** Plays MP4/MKV/WebM/MOV videos in-process using `IMFMediaEngine` + `IDXGISwapChain1` (`FLIP_DISCARD`, 2 buffers) with zero child processes.
- **Image & Animated GIF Player:** Streaming-header WIC + GDI player (`~2 MB` Private WS for static images).
- **Windows 11 24H2+/25H2 Ready (`lively-desktop`):** Supports both raised layered desktop hosting (`WS_EX_NOREDIRECTIONBITMAP` on Build `26100+` / `26200`) and classic `WorkerW` hosting, plus `PerMonitorV2` DPI, `Per` / `Span` / `Duplicate` layouts, and Explorer restart (`TaskbarCreated`) recovery.
- **Smart Auto-Pause Rules (`lively-playback`):** Compatible with Lively 2.2.x pause algorithms (`Grid`, `Foreground`, `All`, `GameMode`), `AppRules.json`, battery/power-saver/RDP/lock-screen pausing, and desktop-only audio.
- **Zero-Idle-RAM Control Panel & Settings UI (`LivelyRS.exe`):** Native Win32 dark-mode UI (~4 MB while open, **0 MB** when closed) with:
  - **Library View:** Double-buffered card grid, WIC-decoded thumbnails, type filters, drag-to-seek, and volume sliders.
  - **Quality & Performance:** Presets (`Low` / `Medium` / `High` / `Ultra` / `Custom`), **Target framerate** (`15–120 fps` live pacing), **Render resolution** (`50%` / `75%` / `100%` live swapchain scaling), **Graphics adapter** selection (Integrated GPU vs. High Performance GPU), plus bloom, shadows, reflections, SSAO, and particle settings saved to `%LOCALAPPDATA%\lively-rs\Graphics.json`.
  - **Playback & Rules:** Scaling, layout, pause mode, fullscreen/focus/battery/power-saver/RDP toggles, desktop-only audio.
  - **Playlists & Hotkeys:** Auto-rotate timer, shuffle, global hotkeys (`Ctrl+Alt+P` pause/resume, `Ctrl+Alt+N` next wallpaper).
  - **Library & System:** Library folder shortcut, `HKCU\...\Run\LivelyRS` autostart toggle, hardware accel toggle, optional low-RAM `mpv` fallback, and desktop icon visibility.
- **Lively 2.2.x Config Compatible (`lively-models`):** Automatically reads your existing `%LOCALAPPDATA%\Lively Wallpaper\` library and settings without modifying them.
- **Single-File Portable Size:** Under **1 MB** release binary (stripped + LTO).

## Benchmarks

Measured on Windows 11 Pro Build `26200` (`1920×1080`, GTX 1650 + Intel UHD 730) playing the same `3840×2160` 60fps 40 Mbps H.264 MP4:

| Metric | Original Lively (`Lively` + `Watchdog` + `mpv`) | **Lively RS (`media-foundation`)** | **Lively RS (Static Image)** |
|---|---:|---:|---:|
| **Task Manager (`PrivateWS`)** | `184.9 MB` | **`118.8 MB`** *(~67 MB when capped/paused)* | **`2.0 MB`** |
| **Working Set (incl. shared)** | `373.7 MB` | **`139.7 MB`** | **`13.2 MB`** |
| **Private Bytes (committed)** | `452.2 MB` | **`142.4 MB`** | **`3.2 MB`** |
| **CPU (active 4K60)** | — | **`0.6%`** | **`~0.0%`** |
| **GPU (`VideoDecode`)** | — | `57%` *(NVDEC; 0% 3D)* | `0%` |
| **Child processes** | `2` | **`0`** | **`0`** |
| **Control Panel UI (open / closed)** | Separate WinUI 3 app | **`4.4 MB` / `0 MB`** | **`4.4 MB` / `0 MB`** |

## Download & Install

Grab the latest release from **[Releases](https://github.com/keshvaking/lively-rs/releases/latest)**:
- **`LivelyRS-Setup-v0.1.0.exe`** — Standard Windows installer (Start Menu / Desktop shortcuts, optional autostart, clean uninstaller).
- **`LivelyRS.exe`** — Portable standalone desktop app (no console window; double-click to start).
- **`lively-rs.exe`** — Portable CLI + daemon binary.

## CLI Usage

```powershell
# Start daemon (restores saved layout)
lively-rs.exe

# Open Control Panel / Settings (exits to 0 MB when closed)
lively-rs.exe ui
lively-rs.exe settings

# Control a running daemon over named pipe IPC
lively-rs.exe status
lively-rs.exe list
lively-rs.exe setwp --file "C:\path\to\wallpaper.mp4"
lively-rs.exe pause          # or resume / toggle / random / reload / shutdown
lively-rs.exe app --scaler uniformFill --volume 50
lively-rs.exe seekwp --value 25
```

## Build from Source

Requires Rust (`stable-x86_64-pc-windows-gnu` or `msvc`).

```powershell
git clone https://github.com/keshvaking/lively-rs.git
cd lively-rs
cargo test --workspace
cargo build --release
```

Binaries are emitted to `target\release\LivelyRS.exe` and `target\release\lively-rs.exe`.  
To build the installer (requires [Inno Setup 6](https://jrsoftware.org/isinfo.php)):

```powershell
ISCC.exe installer\LivelyRS.iss
```

## Workspace Layout

```text
crates/
  lively-models/    # Lively 2.2.x JSON schemas, graphics settings, library scanner, IPC types
  lively-desktop/   # Win32 Progman/WorkerW hosting, Win11 24H2+ raised desktop, monitor manager
  lively-playback/  # Pause/audio decision engine (Grid, Focus, All, GameMode, AppRules)
  lively-player/    # Media Foundation + D3D11 player, WIC/GDI image/GIF player, mpv fallback
  lively-rs/        # Single-instance daemon, IPC server, tray icon, native Win32 UI, LivelyRS.exe
assets/             # App logo (PNG) and multi-resolution icon (ICO)
installer/          # Inno Setup script (LivelyRS.iss)
```

## Scope Notes

- Interactive **Web/HTML wallpapers** (WebView2/CEF) are intentionally omitted to avoid Chromium's 150–500+ MB baseline memory overhead.
- Inspired by and config-compatible with [lively-community/lively](https://github.com/lively-community/lively).

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE) for details.
