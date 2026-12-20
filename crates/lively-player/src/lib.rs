pub mod image_player;
pub mod mf_player;
pub mod mpv_fallback;
pub mod scaler;
pub mod traits;

pub use image_player::ImagePlayer;
pub use mf_player::MfPlayer;
pub use mpv_fallback::MpvFallbackPlayer;
pub use scaler::{compute_video_layout, DestAndSrc};
pub use traits::{PlayerOptions, WallpaperPlayer};

use anyhow::{anyhow, Result};
use lively_models::WallpaperType;
use log::warn;

/// Instantiate the optimal low-RAM wallpaper player backend for `wp_type`.
pub fn create_player(
    wp_type: WallpaperType,
    opts: PlayerOptions,
) -> Result<Box<dyn WallpaperPlayer>> {
    match wp_type {
        WallpaperType::Video | WallpaperType::VideoStream => {
            if opts.prefer_mpv {
                return Ok(Box::new(MpvFallbackPlayer::spawn(opts)?));
            }
            match MfPlayer::spawn(opts.clone()) {
                Ok(player) => Ok(Box::new(player)),
                Err(mf_err) => {
                    warn!(
                        "Media Foundation backend failed ({mf_err:#}); falling back to mpv"
                    );
                    let fallback = MpvFallbackPlayer::spawn(opts).map_err(|mpv_err| {
                        anyhow!(
                            "all video backends failed: Media Foundation ({mf_err:#}); mpv fallback ({mpv_err:#})"
                        )
                    })?;
                    Ok(Box::new(fallback))
                }
            }
        }
        WallpaperType::Picture | WallpaperType::Gif => {
            if opts.prefer_mpv {
                return Ok(Box::new(MpvFallbackPlayer::spawn(opts)?));
            }
            Ok(Box::new(ImagePlayer::spawn(opts)?))
        }
        other => Err(anyhow!(
            "wallpaper type {other:?} is not supported by native lively-player; Web/Chromium/App wallpapers require WebView2 or an external host"
        )),
    }
}
