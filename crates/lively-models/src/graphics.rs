use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityPreset {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
    Custom,
}

impl fmt::Display for QualityPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Low => write!(f, "Low"),
            Self::Medium => write!(f, "Medium"),
            Self::High => write!(f, "High"),
            Self::Ultra => write!(f, "Ultra"),
            Self::Custom => write!(f, "Custom"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShadowQuality {
    Off,
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

impl ShadowQuality {
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::Ultra,
            Self::Ultra => Self::Off,
        }
    }
}

impl fmt::Display for ShadowQuality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => write!(f, "Off"),
            Self::Low => write!(f, "Low"),
            Self::Medium => write!(f, "Medium"),
            Self::High => write!(f, "High"),
            Self::Ultra => write!(f, "Ultra"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsAdapterPref {
    #[default]
    Integrated,
    HighPerformance,
    Auto,
}

impl GraphicsAdapterPref {
    pub fn label(self) -> &'static str {
        match self {
            Self::Integrated => "Integrated GPU (Recommended)",
            Self::HighPerformance => "High Performance GPU",
            Self::Auto => "System Default (Auto)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Integrated => Self::HighPerformance,
            Self::HighPerformance => Self::Auto,
            Self::Auto => Self::Integrated,
        }
    }
}

impl fmt::Display for GraphicsAdapterPref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphicsSettings {
    pub preset: QualityPreset,
    pub target_fps: u32,
    pub render_resolution_pct: u32,
    pub particle_density_pct: u32,
    pub bloom: bool,
    pub shadow_quality: ShadowQuality,
    pub reflections: bool,
    pub ssao: bool,
    pub adapter_pref: GraphicsAdapterPref,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        Self {
            preset: QualityPreset::High,
            target_fps: 30,
            render_resolution_pct: 100,
            particle_density_pct: 100,
            bloom: true,
            shadow_quality: ShadowQuality::High,
            reflections: true,
            ssao: true,
            adapter_pref: GraphicsAdapterPref::Integrated,
        }
    }
}

impl GraphicsSettings {
    pub fn apply_preset(&mut self, preset: QualityPreset) {
        self.preset = preset;
        match preset {
            QualityPreset::Low => {
                self.target_fps = 15;
                self.render_resolution_pct = 50;
                self.particle_density_pct = 50;
                self.bloom = false;
                self.shadow_quality = ShadowQuality::Low;
                self.reflections = false;
                self.ssao = false;
            }
            QualityPreset::Medium => {
                self.target_fps = 30;
                self.render_resolution_pct = 75;
                self.particle_density_pct = 75;
                self.bloom = true;
                self.shadow_quality = ShadowQuality::Medium;
                self.reflections = false;
                self.ssao = false;
            }
            QualityPreset::High => {
                self.target_fps = 30;
                self.render_resolution_pct = 100;
                self.particle_density_pct = 100;
                self.bloom = true;
                self.shadow_quality = ShadowQuality::High;
                self.reflections = true;
                self.ssao = true;
            }
            QualityPreset::Ultra => {
                self.target_fps = 60;
                self.render_resolution_pct = 100;
                self.particle_density_pct = 100;
                self.bloom = true;
                self.shadow_quality = ShadowQuality::Ultra;
                self.reflections = true;
                self.ssao = true;
            }
            QualityPreset::Custom => {}
        }
    }

    pub fn sanitized(mut self) -> Self {
        self.target_fps = self.target_fps.clamp(5, 240);
        self.render_resolution_pct = self.render_resolution_pct.clamp(25, 100);
        self.particle_density_pct = self.particle_density_pct.clamp(10, 100);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistSettings {
    pub enabled: bool,
    pub shuffle: bool,
    pub interval_minutes: u32,
}

impl Default for PlaylistSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            shuffle: true,
            interval_minutes: 15,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ExtendedSettings {
    pub graphics: GraphicsSettings,
    pub playlist: PlaylistSettings,
    pub hotkeys_enabled: bool,
    pub prefer_mpv: bool,
}
