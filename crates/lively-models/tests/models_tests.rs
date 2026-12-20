use lively_models::*;
use std::path::Path;

#[test]
fn parses_real_lively_settings_json() {
    let raw = r#"{
        "AppVersion": "2.2.1.0",
        "AppFocusPause": 1,
        "AppFullscreenPause": 0,
        "BatteryPause": 1,
        "RemoteDesktopPause": 0,
        "PowerSaveModePause": 1,
        "DisplayPauseSettings": 0,
        "ProcessMonitorAlgorithm": 3,
        "ScalerVideo": 1,
        "ScalerGif": 1,
        "WallpaperArrangement": 0,
        "ProcessTimerInterval": 500,
        "InputForward": 1,
        "MouseInputMovAlways": true,
        "VideoPlayer": 5,
        "VideoPlayerHwAccel": true,
        "AudioVolumeGlobal": 75,
        "AudioOnlyOnDesktop": true,
        "ScreensaverArragement": 2,
        "SelectedDisplay": {
            "isStale": false,
            "Bounds": "0, 0, 1920, 1080",
            "DeviceId": "\\\\?\\DISPLAY#SAM7707#5&cb2bf5f&0&UID4353#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}",
            "DeviceName": "\\\\.\\DISPLAY1",
            "DisplayName": "Generic PnP Monitor",
            "HMonitor": { "value": 65537 },
            "Index": 1,
            "IsPrimary": true,
            "WorkingArea": "0, 0, 1920, 1032"
        },
        "ProcessMonitorGridTileCoverageThreshold": 0.05,
        "ProcessMonitorGridTileSize": 50,
        "DisplayAudioOutput": 1
    }"#;
    let s: SettingsModel = serde_json::from_str(raw).expect("parse SettingsModel");
    assert_eq!(s.app_focus_pause, AppRules::Ignore);
    assert_eq!(s.app_fullscreen_pause, AppRules::Pause);
    assert_eq!(s.process_monitor_algorithm, ProcessMonitorAlgorithm::Grid);
    assert_eq!(s.wallpaper_arrangement, WallpaperArrangement::Per);
    assert_eq!(s.screensaver_arragement, WallpaperArrangement::Duplicate);
    assert_eq!(s.audio_volume_global, 75);
    let disp = s.selected_display.expect("selected_display");
    assert_eq!(disp.bounds, ScreenRect::new(0, 0, 1920, 1080));
    assert_eq!(disp.working_area, ScreenRect::new(0, 0, 1920, 1032));
    assert_eq!(disp.h_monitor.value, 65537);
    assert!(disp.is_primary);
}

#[test]
fn parses_lively_info_and_infers_types() {
    let raw = r#"{
        "AppVersion": "1.0.0.0",
        "Title": "reze",
        "Thumbnail": "w0os4l5m.1cz.jpg",
        "Type": 7,
        "FileName": "reze.mp4",
        "IsAbsolutePath": false
    }"#;
    let info: LivelyInfoModel = serde_json::from_str(raw).unwrap();
    assert_eq!(info.wallpaper_type, WallpaperType::Video);
    assert_eq!(infer_wallpaper_type(Path::new("foo.MP4")), Some(WallpaperType::Video));
    assert_eq!(infer_wallpaper_type(Path::new("a.gif")), Some(WallpaperType::Gif));
    assert_eq!(infer_wallpaper_type(Path::new("b.webp")), Some(WallpaperType::Picture));
    assert_eq!(infer_wallpaper_type(Path::new("index.html")), Some(WallpaperType::Web));
}

#[test]
fn rect_roundtrip_and_intersection() {
    let r = ScreenRect::new(100, -50, 1920, 1080);
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(json, r#""100, -50, 1920, 1080""#);
    let back: ScreenRect = serde_json::from_str(&json).unwrap();
    assert_eq!(back, r);

    let a = ScreenRect::new(0, 0, 1000, 1000);
    let b = ScreenRect::new(500, 500, 1000, 1000);
    assert_eq!(a.intersection(b), ScreenRect::new(500, 500, 500, 500));
    assert_eq!(a.intersection(ScreenRect::new(2000, 0, 100, 100)).area(), 0);
}

#[test]
fn ipc_command_roundtrip() {
    let cmd = IpcCommand::SetWallpaper {
        file: r"C:\wall\a.mp4".to_string(),
        monitor: Some(1),
    };
    let s = serde_json::to_string(&cmd).unwrap();
    let back: IpcCommand = serde_json::from_str(&s).unwrap();
    match back {
        IpcCommand::SetWallpaper { file, monitor } => {
            assert_eq!(file, r"C:\wall\a.mp4");
            assert_eq!(monitor, Some(1));
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn rect_right_bottom_saturate() {
    let pos_overflow = ScreenRect::new(i32::MAX - 5, 10, 100, i32::MAX);
    assert_eq!(pos_overflow.right(), i32::MAX);
    assert_eq!(pos_overflow.bottom(), i32::MAX);

    let neg_overflow = ScreenRect::new(i32::MIN + 5, -100, -100, i32::MIN);
    assert_eq!(neg_overflow.right(), i32::MIN);
    assert_eq!(neg_overflow.bottom(), i32::MIN);

    let normal = ScreenRect::new(10, 20, 300, 400);
    assert_eq!(normal.right(), 310);
    assert_eq!(normal.bottom(), 420);
}

#[test]
fn save_json_atomic_roundtrip() {
    let dir = std::env::temp_dir().join(format!(
        "lively_models_atomic_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("nested").join("Settings.json");
    let tmp_path = dir.join("nested").join("Settings.json.tmp");

    let mut s1 = SettingsModel::default();
    s1.audio_volume_global = 42;
    save_json(&path, &s1).expect("first save_json");
    assert!(path.exists());
    assert!(!tmp_path.exists());
    let loaded1: SettingsModel = load_json(&path).expect("first load_json");
    assert_eq!(loaded1.audio_volume_global, 42);

    // Overwrite existing file atomically
    let mut s2 = s1;
    s2.audio_volume_global = 88;
    s2.startup = false;
    save_json(&path, &s2).expect("overwrite save_json");
    assert!(path.exists());
    assert!(!tmp_path.exists());
    let loaded2: SettingsModel = load_json(&path).expect("second load_json");
    assert_eq!(loaded2.audio_volume_global, 88);
    assert!(!loaded2.startup);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolve_wallpaper_asset_paths_subdirs_and_traversal() {
    let dir = std::env::temp_dir().join(format!(
        "lively_models_library_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let info_path = dir.join("LivelyInfo.json");

    // Relative subdirectories preserved
    let info = LivelyInfoModel {
        title: Some("SubdirTest".to_string()),
        thumbnail: Some("assets/thumbs/t.jpg".to_string()),
        preview: Some("./previews/p.gif".to_string()),
        file_name: Some("index.html".to_string()),
        wallpaper_type: WallpaperType::Web,
        ..Default::default()
    };
    save_json(&info_path, &info).unwrap();
    let resolved = resolve_wallpaper(&dir).expect("resolve subdir");
    assert_eq!(
        resolved.thumbnail_path,
        Some(dir.join("assets").join("thumbs").join("t.jpg"))
    );
    assert_eq!(
        resolved.preview_path,
        Some(dir.join("previews").join("p.gif"))
    );

    // Parent traversal rejected
    let traversal = LivelyInfoModel {
        thumbnail: Some("../secret.jpg".to_string()),
        preview: Some("assets/../../secret.gif".to_string()),
        ..info
    };
    save_json(&info_path, &traversal).unwrap();
    let resolved_bad = resolve_wallpaper(&dir).expect("resolve traversal");
    assert_eq!(resolved_bad.thumbnail_path, None);
    assert_eq!(resolved_bad.preview_path, None);

    // Absolute path safely strips to file_name inside info_dir
    let abs = LivelyInfoModel {
        thumbnail: Some(r"C:\other\dir\thumb.png".to_string()),
        preview: Some(r"C:\other\..\dir\prev.gif".to_string()),
        ..traversal
    };
    save_json(&info_path, &abs).unwrap();
    let resolved_abs = resolve_wallpaper(&dir).expect("resolve abs");
    assert_eq!(resolved_abs.thumbnail_path, Some(dir.join("thumb.png")));
    assert_eq!(resolved_abs.preview_path, None);

    let _ = std::fs::remove_dir_all(&dir);
}
