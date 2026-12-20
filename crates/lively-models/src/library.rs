use crate::enums::WallpaperType;
use crate::settings::{load_json, LivelyInfoModel};
use anyhow::{Context, Result};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "wmv", "avi", "flv", "m4v", "mkv", "mov", "mp4", "mp4v", "mpeg4", "mpg", "webm", "ogm", "ogv",
    "ogx",
];
pub const PICTURE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp", "jfif",
];
pub const GIF_EXTENSIONS: &[&str] = &["gif"];

#[derive(Debug, Clone)]
pub struct ResolvedWallpaper {
    pub info: LivelyInfoModel,
    pub info_dir: PathBuf,
    pub file_path: PathBuf,
    pub thumbnail_path: Option<PathBuf>,
    pub preview_path: Option<PathBuf>,
    pub is_online: bool,
}

impl ResolvedWallpaper {
    pub fn display_title(&self) -> String {
        self.info
            .title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                self.file_path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Untitled".to_string())
    }
}

pub fn infer_wallpaper_type(path: &Path) -> Option<WallpaperType> {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if VIDEO_EXTENSIONS.contains(&lower.as_str()) {
            return Some(WallpaperType::Video);
        }
        if GIF_EXTENSIONS.contains(&lower.as_str()) {
            return Some(WallpaperType::Gif);
        }
        if PICTURE_EXTENSIONS.contains(&lower.as_str()) {
            return Some(WallpaperType::Picture);
        }
        if lower == "html" || lower == "htm" {
            return Some(WallpaperType::Web);
        }
        if lower == "exe" {
            return Some(WallpaperType::App);
        }
    }
    None
}

/// Resolves a wallpaper from either:
/// - a Lively wallpaper folder containing `LivelyInfo.json`
/// - a direct `LivelyInfo.json` path
/// - a raw media file (`.mp4`, `.mkv`, `.gif`, `.png`, `.jpg`, etc.)
pub fn resolve_wallpaper(target: &Path) -> Result<ResolvedWallpaper> {
    if target.is_dir() {
        let info_path = target.join("LivelyInfo.json");
        return resolve_from_info_file(&info_path);
    }
    if target
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("LivelyInfo.json"))
    {
        return resolve_from_info_file(target);
    }
    let wp_type = infer_wallpaper_type(target)
        .with_context(|| format!("unsupported wallpaper file type: {}", target.display()))?;
    let info_dir = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let title = target
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Wallpaper".to_string());
    let file_name = target.to_string_lossy().into_owned();
    let info = LivelyInfoModel {
        title: Some(title),
        wallpaper_type: wp_type,
        file_name: Some(file_name),
        is_absolute_path: true,
        ..Default::default()
    };
    Ok(ResolvedWallpaper {
        info,
        info_dir,
        file_path: target.to_path_buf(),
        thumbnail_path: None,
        preview_path: None,
        is_online: false,
    })
}

fn resolve_asset_path(info_dir: &Path, raw: &str) -> Option<PathBuf> {
    if raw.trim().is_empty() {
        return None;
    }
    let path = Path::new(raw);
    let mut clean = PathBuf::new();
    let mut has_root_or_prefix = false;
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => return None,
            Component::Prefix(_) | Component::RootDir => has_root_or_prefix = true,
        }
    }
    if has_root_or_prefix {
        return path.file_name().map(|name| info_dir.join(name));
    }
    if clean.as_os_str().is_empty() {
        None
    } else {
        Some(info_dir.join(clean))
    }
}

fn resolve_from_info_file(info_path: &Path) -> Result<ResolvedWallpaper> {
    let info: LivelyInfoModel = load_json(info_path)?;
    let info_dir = info_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let raw_file = info
        .file_name
        .as_deref()
        .context("LivelyInfo.json missing FileName")?;
    let is_online = matches!(
        info.wallpaper_type,
        WallpaperType::Url | WallpaperType::VideoStream
    );
    let file_path = if info.is_absolute_path || is_online {
        PathBuf::from(raw_file)
    } else {
        info_dir.join(raw_file)
    };
    let thumbnail_path = info
        .thumbnail
        .as_deref()
        .and_then(|t| resolve_asset_path(&info_dir, t));
    let preview_path = info
        .preview
        .as_deref()
        .and_then(|p| resolve_asset_path(&info_dir, p));

    Ok(ResolvedWallpaper {
        info,
        info_dir,
        file_path,
        thumbnail_path,
        preview_path,
        is_online,
    })
}

/// Scans `<wallpaper_dir>\wallpapers` and `<wallpaper_dir>\SaveData\wptmp`,
/// matching Lively's exact library discovery behavior.
pub fn scan_library(wallpaper_dir: &Path) -> Vec<ResolvedWallpaper> {
    let roots = [
        wallpaper_dir.join("wallpapers"),
        wallpaper_dir.join("SaveData").join("wptmp"),
    ];
    let mut items = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let info_path = path.join("LivelyInfo.json");
            if !info_path.exists() {
                continue;
            }
            if let Ok(resolved) = resolve_from_info_file(&info_path) {
                items.push(resolved);
            }
        }
    }
    items
}
