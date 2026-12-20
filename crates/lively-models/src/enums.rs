use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

macro_rules! int_enum {
    ($name:ident, $default:ident, { $($variant:ident = $val:expr),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(i32)]
        pub enum $name {
            $($variant = $val),+
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl $name {
            pub fn from_i32(v: i32) -> Option<Self> {
                match v {
                    $($val => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub fn as_i32(self) -> i32 {
                self as i32
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_i32(*self as i32)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let v = i32::deserialize(deserializer)?;
                Self::from_i32(v).ok_or_else(|| {
                    serde::de::Error::custom(format!("invalid {} value: {}", stringify!($name), v))
                })
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{:?}", self)
            }
        }
    };
}

int_enum!(WallpaperType, Web, {
    App = 0,
    Web = 1,
    WebAudio = 2,
    Url = 3,
    Bizhawk = 4,
    Unity = 5,
    Godot = 6,
    Video = 7,
    Gif = 8,
    UnityAudio = 9,
    VideoStream = 10,
    Picture = 11,
});

int_enum!(WallpaperScaler, Fill, {
    None = 0,
    Fill = 1,
    Uniform = 2,
    UniformFill = 3,
    Auto = 4,
});

int_enum!(WallpaperArrangement, Per, {
    Per = 0,
    Span = 1,
    Duplicate = 2,
});

int_enum!(AppRules, Ignore, {
    Pause = 0,
    Ignore = 1,
    Kill = 2,
});

int_enum!(PlaybackPolicy, Automatic, {
    Automatic = 0,
    AlwaysPaused = 1,
});

int_enum!(ProcessMonitorAlgorithm, Grid, {
    Foreground = 0,
    All = 1,
    GameMode = 2,
    Grid = 3,
});

int_enum!(DisplayPause, PerDisplay, {
    PerDisplay = 0,
    All = 1,
});

int_enum!(InputForwardMode, Mouse, {
    Off = 0,
    Mouse = 1,
    MouseKeyboard = 2,
});

int_enum!(AppTheme, Dark, {
    Auto = 0,
    Light = 1,
    Dark = 2,
});

int_enum!(AppThemeBackground, DefaultMica, {
    DefaultMica = 0,
    DefaultAcrylic = 1,
    Dynamic = 2,
    Custom = 3,
});

int_enum!(DisplayAudioMode, All, {
    Selection = 0,
    All = 1,
});

int_enum!(DisplayIdentificationMode, DeviceId, {
    DeviceName = 0,
    DeviceId = 1,
    ScreenLayout = 2,
});

int_enum!(LivelyGifPlayer, Mpv, {
    Win10Img = 0,
    LibMpvExt = 1,
    Mpv = 2,
    LibVlcExt = 3,
});

int_enum!(LivelyGuiState, Normal, {
    Normal = 0,
    Lite = 1,
    Headless = 2,
});

int_enum!(LivelyMediaPlayer, Wmf, {
    Wmf = 0,
    LibVlc = 1,
    LibVlcExt = 2,
    LibMpv = 3,
    LibMpvExt = 4,
    Mpv = 5,
    Vlc = 6,
});

int_enum!(LivelyPicturePlayer, Mpv, {
    Picture = 0,
    WinApi = 1,
    Mpv = 2,
    Wmf = 3,
});

int_enum!(LivelyWebBrowser, WebView2, {
    Cef = 0,
    WebView2 = 1,
});

int_enum!(ScreensaverIdleTime, None, {
    None = 0,
    Min1 = 1,
    Min2 = 2,
    Min3 = 3,
    Min5 = 5,
    Min10 = 10,
    Min15 = 15,
    Min20 = 20,
    Min25 = 25,
    Min30 = 30,
    Min45 = 45,
    Min60 = 60,
    Min120 = 120,
});

int_enum!(ScreensaverType, Wallpaper, {
    Wallpaper = 0,
    Different = 1,
});

int_enum!(StreamQualitySuggestion, High, {
    Lowest = 0,
    Low = 1,
    LowMedium = 2,
    Medium = 3,
    MediumHigh = 4,
    High = 5,
    Highest = 6,
});

int_enum!(TargetColorspaceHintMode, Target, {
    Target = 0,
    Source = 1,
    SourceDynamic = 2,
});

int_enum!(TaskbarTheme, None, {
    None = 0,
    Clear = 1,
    Blur = 2,
    Fluent = 3,
    Color = 4,
    Wallpaper = 5,
    WallpaperFluent = 6,
});

impl WallpaperArrangement {
    pub fn from_cli_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "per" | "perdisplay" => Some(Self::Per),
            "span" => Some(Self::Span),
            "duplicate" | "dup" => Some(Self::Duplicate),
            _ => None,
        }
    }
}

impl WallpaperScaler {
    pub fn from_cli_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "fill" => Some(Self::Fill),
            "uniform" | "fit" => Some(Self::Uniform),
            "uniformfill" | "uniform_fill" | "cover" => Some(Self::UniformFill),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}
