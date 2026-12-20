use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

/// Physical pixel rectangle compatible with Newtonsoft's `System.Drawing.Rectangle`
/// string serialization (`"X, Y, Width, Height"`) as well as `{ x, y, width, height }` objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ScreenRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn left(self) -> i32 {
        self.x
    }

    pub const fn top(self) -> i32 {
        self.y
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn area(self) -> i64 {
        if self.width <= 0 || self.height <= 0 {
            0
        } else {
            self.width as i64 * self.height as i64
        }
    }

    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn intersection(self, other: Self) -> Self {
        let l = self.left().max(other.left());
        let t = self.top().max(other.top());
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        if r <= l || b <= t {
            Self::default()
        } else {
            Self::new(l, t, r - l, b - t)
        }
    }

    pub fn parse_str(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return Err(format!("expected 4 comma-separated ints in ScreenRect, got: {s}"));
        }
        let x = parts[0].parse::<i32>().map_err(|e| e.to_string())?;
        let y = parts[1].parse::<i32>().map_err(|e| e.to_string())?;
        let width = parts[2].parse::<i32>().map_err(|e| e.to_string())?;
        let height = parts[3].parse::<i32>().map_err(|e| e.to_string())?;
        Ok(Self { x, y, width, height })
    }
}

impl fmt::Display for ScreenRect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}, {}, {}", self.x, self.y, self.width, self.height)
    }
}

impl Serialize for ScreenRect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ScreenRect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Str(String),
            Obj {
                #[serde(alias = "X")]
                x: i32,
                #[serde(alias = "Y")]
                y: i32,
                #[serde(alias = "Width")]
                width: i32,
                #[serde(alias = "Height")]
                height: i32,
            },
        }
        match Repr::deserialize(deserializer)? {
            Repr::Str(s) => Self::parse_str(&s).map_err(serde::de::Error::custom),
            Repr::Obj { x, y, width, height } => Ok(Self { x, y, width, height }),
        }
    }
}
