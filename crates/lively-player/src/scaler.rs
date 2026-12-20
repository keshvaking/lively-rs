use lively_models::WallpaperScaler;
use windows::Win32::Foundation::RECT;
use windows::Win32::Media::MediaFoundation::MFVideoNormalizedRect;

/// Destination pixel rectangle within the target surface and normalized
/// source crop rectangle (`0.0..=1.0`) within the decoded video frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DestAndSrc {
    pub dst: RECT,
    pub src_norm: MFVideoNormalizedRect,
}

impl DestAndSrc {
    #[inline]
    pub fn full_src() -> MFVideoNormalizedRect {
        MFVideoNormalizedRect {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        }
    }
}

/// Compute destination and normalized source crop rectangles for fitting a
/// `(video_w, video_h)` frame into a `(target_w, target_h)` surface according
/// to `scaler`.
pub fn compute_video_layout(
    video_w: u32,
    video_h: u32,
    target_w: u32,
    target_h: u32,
    scaler: WallpaperScaler,
) -> DestAndSrc {
    let full_src = DestAndSrc::full_src();
    let tw = target_w.max(1) as i32;
    let th = target_h.max(1) as i32;
    let full_dst = RECT {
        left: 0,
        top: 0,
        right: tw,
        bottom: th,
    };

    if video_w == 0 || video_h == 0 || target_w == 0 || target_h == 0 {
        return DestAndSrc {
            dst: full_dst,
            src_norm: full_src,
        };
    }

    let vw = video_w as f64;
    let vh = video_h as f64;
    let tfw = target_w as f64;
    let tfh = target_h as f64;

    match scaler {
        WallpaperScaler::Fill => DestAndSrc {
            dst: full_dst,
            src_norm: full_src,
        },
        WallpaperScaler::None => {
            // Centered at native pixel size; if larger than target, crop symmetrically.
            let (dst_left, dst_right, src_left, src_right) = if video_w <= target_w {
                let left = ((target_w - video_w) / 2) as i32;
                (left, left + video_w as i32, 0.0f32, 1.0f32)
            } else {
                let crop_frac = (target_w as f64 / vw).clamp(0.0, 1.0);
                let margin = ((1.0 - crop_frac) * 0.5) as f32;
                (0, tw, margin, 1.0 - margin)
            };

            let (dst_top, dst_bottom, src_top, src_bottom) = if video_h <= target_h {
                let top = ((target_h - video_h) / 2) as i32;
                (top, top + video_h as i32, 0.0f32, 1.0f32)
            } else {
                let crop_frac = (target_h as f64 / vh).clamp(0.0, 1.0);
                let margin = ((1.0 - crop_frac) * 0.5) as f32;
                (0, th, margin, 1.0 - margin)
            };

            DestAndSrc {
                dst: RECT {
                    left: dst_left,
                    top: dst_top,
                    right: dst_right,
                    bottom: dst_bottom,
                },
                src_norm: MFVideoNormalizedRect {
                    left: src_left,
                    top: src_top,
                    right: src_right,
                    bottom: src_bottom,
                },
            }
        }
        WallpaperScaler::Uniform | WallpaperScaler::Auto => {
            // Letterbox / pillarbox preserving aspect ratio inside target.
            let video_ar = vw / vh;
            let target_ar = tfw / tfh;

            let (dst_w, dst_h) = if video_ar > target_ar {
                // Wider than target -> fit width, letterbox top/bottom.
                let w = tfw;
                let h = (tfw / video_ar).min(tfh);
                (w.round() as i32, h.round() as i32)
            } else {
                // Taller than target -> fit height, pillarbox left/right.
                let h = tfh;
                let w = (tfh * video_ar).min(tfw);
                (w.round() as i32, h.round() as i32)
            };

            let dst_w = dst_w.clamp(1, tw);
            let dst_h = dst_h.clamp(1, th);
            let left = (tw - dst_w) / 2;
            let top = (th - dst_h) / 2;

            DestAndSrc {
                dst: RECT {
                    left,
                    top,
                    right: left + dst_w,
                    bottom: top + dst_h,
                },
                src_norm: full_src,
            }
        }
        WallpaperScaler::UniformFill => {
            // Cover target preserving aspect ratio by center-cropping source.
            let video_ar = vw / vh;
            let target_ar = tfw / tfh;

            let src_norm = if video_ar > target_ar {
                // Video is wider than target -> crop left & right.
                let visible_w = (target_ar / video_ar).clamp(0.0, 1.0);
                let margin = ((1.0 - visible_w) * 0.5) as f32;
                MFVideoNormalizedRect {
                    left: margin,
                    top: 0.0,
                    right: 1.0 - margin,
                    bottom: 1.0,
                }
            } else if video_ar < target_ar {
                // Video is taller than target -> crop top & bottom.
                let visible_h = (video_ar / target_ar).clamp(0.0, 1.0);
                let margin = ((1.0 - visible_h) * 0.5) as f32;
                MFVideoNormalizedRect {
                    left: 0.0,
                    top: margin,
                    right: 1.0,
                    bottom: 1.0 - margin,
                }
            } else {
                full_src
            };

            DestAndSrc {
                dst: full_dst,
                src_norm,
            }
        }
    }
}

/// Returns `true` when the computed destination does not completely cover the
/// target surface (so letterbox/pillarbox margins should be cleared to black).
#[inline]
pub fn needs_background_clear(layout: &DestAndSrc, target_w: u32, target_h: u32) -> bool {
    layout.dst.left > 0
        || layout.dst.top > 0
        || layout.dst.right < target_w as i32
        || layout.dst.bottom < target_h as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn zero_size_guards() {
        let cases = [
            (0, 1080, 1920, 1080),
            (1920, 0, 1920, 1080),
            (1920, 1080, 0, 1080),
            (1920, 1080, 1920, 0),
            (0, 0, 0, 0),
        ];
        for (vw, vh, tw, th) in cases {
            let r = compute_video_layout(vw, vh, tw, th, WallpaperScaler::UniformFill);
            assert!(approx(r.src_norm.left, 0.0));
            assert!(approx(r.src_norm.top, 0.0));
            assert!(approx(r.src_norm.right, 1.0));
            assert!(approx(r.src_norm.bottom, 1.0));
            assert!(r.dst.right >= 1 && r.dst.bottom >= 1);
        }
    }

    #[test]
    fn fill_always_covers_full_target() {
        let r = compute_video_layout(2560, 1080, 1920, 1080, WallpaperScaler::Fill);
        assert_eq!(r.dst.left, 0);
        assert_eq!(r.dst.top, 0);
        assert_eq!(r.dst.right, 1920);
        assert_eq!(r.dst.bottom, 1080);
        assert!(approx(r.src_norm.left, 0.0));
        assert!(approx(r.src_norm.right, 1.0));
        assert!(approx(r.src_norm.top, 0.0));
        assert!(approx(r.src_norm.bottom, 1.0));
        assert!(!needs_background_clear(&r, 1920, 1080));
    }

    #[test]
    fn uniform_and_auto_16_9_to_16_9() {
        for scaler in [WallpaperScaler::Uniform, WallpaperScaler::Auto] {
            let r = compute_video_layout(1280, 720, 1920, 1080, scaler);
            assert_eq!((r.dst.left, r.dst.top, r.dst.right, r.dst.bottom), (0, 0, 1920, 1080));
            assert!(approx(r.src_norm.left, 0.0));
            assert!(approx(r.src_norm.right, 1.0));
        }
    }

    #[test]
    fn uniform_16_9_to_4_3_letterboxes() {
        let r = compute_video_layout(1920, 1080, 1600, 1200, WallpaperScaler::Uniform);
        assert_eq!(r.dst.left, 0);
        assert_eq!(r.dst.right, 1600);
        assert_eq!(r.dst.bottom - r.dst.top, 900);
        assert_eq!(r.dst.top, 150);
        assert_eq!(r.dst.bottom, 1050);
        assert!(needs_background_clear(&r, 1600, 1200));
    }

    #[test]
    fn uniform_21_9_to_16_9_letterboxes() {
        let r = compute_video_layout(2520, 1080, 1920, 1080, WallpaperScaler::Uniform);
        // 2520/1080 = 2.3333, width = 1920 -> height = 1920 / (7/3) = 822.86 -> 823
        assert_eq!(r.dst.left, 0);
        assert_eq!(r.dst.right, 1920);
        let h = r.dst.bottom - r.dst.top;
        assert!((h - 823).abs() <= 1, "expected ~823, got {h}");
        assert!(((r.dst.top) - (1080 - h) / 2).abs() <= 1);
    }

    #[test]
    fn uniform_4_3_to_16_9_pillarboxes() {
        let r = compute_video_layout(1200, 900, 1920, 1080, WallpaperScaler::Uniform);
        assert_eq!(r.dst.top, 0);
        assert_eq!(r.dst.bottom, 1080);
        assert_eq!(r.dst.right - r.dst.left, 1440);
        assert_eq!(r.dst.left, 240);
        assert_eq!(r.dst.right, 1680);
    }

    #[test]
    fn uniform_fill_16_9_to_16_9() {
        let r = compute_video_layout(1920, 1080, 1280, 720, WallpaperScaler::UniformFill);
        assert_eq!((r.dst.left, r.dst.top, r.dst.right, r.dst.bottom), (0, 0, 1280, 720));
        assert!(approx(r.src_norm.left, 0.0));
        assert!(approx(r.src_norm.right, 1.0));
        assert!(approx(r.src_norm.top, 0.0));
        assert!(approx(r.src_norm.bottom, 1.0));
    }

    #[test]
    fn uniform_fill_16_9_to_4_3_crops_sides() {
        let r = compute_video_layout(1920, 1080, 1600, 1200, WallpaperScaler::UniformFill);
        assert_eq!((r.dst.left, r.dst.top, r.dst.right, r.dst.bottom), (0, 0, 1600, 1200));
        // target_ar = 4/3, video_ar = 16/9 -> visible_w = 0.75, margin = 0.125
        assert!(approx(r.src_norm.left, 0.125));
        assert!(approx(r.src_norm.right, 0.875));
        assert!(approx(r.src_norm.top, 0.0));
        assert!(approx(r.src_norm.bottom, 1.0));
    }

    #[test]
    fn uniform_fill_21_9_to_16_9_crops_sides() {
        let r = compute_video_layout(2520, 1080, 1920, 1080, WallpaperScaler::UniformFill);
        // target_ar = 16/9, video_ar = 7/3 -> visible_w = 16/21 = 0.7619047, margin = 0.1190476
        let expected_w = (16.0 / 9.0) / (7.0 / 3.0);
        let expected_margin = ((1.0 - expected_w) * 0.5) as f32;
        assert!(approx(r.src_norm.left, expected_margin));
        assert!(approx(r.src_norm.right, 1.0 - expected_margin));
        assert!(approx(r.src_norm.top, 0.0));
        assert!(approx(r.src_norm.bottom, 1.0));
    }

    #[test]
    fn uniform_fill_4_3_to_16_9_crops_top_bottom() {
        let r = compute_video_layout(1600, 1200, 1920, 1080, WallpaperScaler::UniformFill);
        // video_ar = 4/3, target_ar = 16/9 -> visible_h = 0.75, margin = 0.125
        assert!(approx(r.src_norm.left, 0.0));
        assert!(approx(r.src_norm.right, 1.0));
        assert!(approx(r.src_norm.top, 0.125));
        assert!(approx(r.src_norm.bottom, 0.875));
    }

    #[test]
    fn none_smaller_video_centers_native() {
        let r = compute_video_layout(1280, 720, 1920, 1080, WallpaperScaler::None);
        assert_eq!(r.dst.left, 320);
        assert_eq!(r.dst.top, 180);
        assert_eq!(r.dst.right, 1600);
        assert_eq!(r.dst.bottom, 900);
        assert!(approx(r.src_norm.left, 0.0));
        assert!(approx(r.src_norm.top, 0.0));
        assert!(approx(r.src_norm.right, 1.0));
        assert!(approx(r.src_norm.bottom, 1.0));
        assert!(needs_background_clear(&r, 1920, 1080));
    }

    #[test]
    fn none_larger_video_crops_symmetrically() {
        let r = compute_video_layout(3840, 2160, 1920, 1080, WallpaperScaler::None);
        assert_eq!((r.dst.left, r.dst.top, r.dst.right, r.dst.bottom), (0, 0, 1920, 1080));
        assert!(approx(r.src_norm.left, 0.25));
        assert!(approx(r.src_norm.right, 0.75));
        assert!(approx(r.src_norm.top, 0.25));
        assert!(approx(r.src_norm.bottom, 0.75));
    }

    #[test]
    fn none_mixed_axis_crop_and_center() {
        let r = compute_video_layout(2560, 720, 1920, 1080, WallpaperScaler::None);
        // Width cropped: 1920/2560 = 0.75 -> margin 0.125
        // Height centered: (1080-720)/2 = 180
        assert_eq!((r.dst.left, r.dst.top, r.dst.right, r.dst.bottom), (0, 180, 1920, 900));
        assert!(approx(r.src_norm.left, 0.125));
        assert!(approx(r.src_norm.right, 0.875));
        assert!(approx(r.src_norm.top, 0.0));
        assert!(approx(r.src_norm.bottom, 1.0));
    }
}
