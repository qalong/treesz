//! Lightweight settings persistence (plain `key=value` file, no extra deps).
//!
//! Stored under `%APPDATA%/treesz/config.ini` on Windows,
//! `~/Library/Application Support/treesz/config.ini` on macOS, and
//! `$HOME/.config/treesz/config.ini` on other Unix systems.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeChoice {
    System,
    Dark,
    Light,
}

impl ThemeChoice {
    pub fn from_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }

    /// Compact representation for the render-time global used by menus.
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Dark,
            2 => Self::Light,
            _ => Self::System,
        }
    }

    pub fn to_code(self) -> u8 {
        match self {
            Self::System => 0,
            Self::Dark => 1,
            Self::Light => 2,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Dark => "深色",
            Self::Light => "浅色",
        }
    }
}

/// Treemap color scheme. `Deep` is the default: larger items are drawn darker.
/// `Cool` keeps the original cool palette where larger items are brighter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TreemapPalette {
    Deep,
    Cool,
}

impl TreemapPalette {
    pub fn from_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "cool" => Self::Cool,
            _ => Self::Deep,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deep => "deep",
            Self::Cool => "cool",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Deep => "深色渐变（越大越深）",
            Self::Cool => "冷色渐变（越大越亮）",
        }
    }

    pub fn from_code(code: u8) -> Self {
        if code == 1 { Self::Cool } else { Self::Deep }
    }

    pub fn to_code(self) -> u8 {
        match self {
            Self::Deep => 0,
            Self::Cool => 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub theme: ThemeChoice,
    pub palette: TreemapPalette,
    pub show_list: bool,
    pub show_chart: bool,
    pub last_path: Option<PathBuf>,
    pub recent: Vec<PathBuf>,
    pub favorites: Vec<PathBuf>,
    pub exclusions: String,
    pub saved_filter: String,
    pub language: usize,
    /// User-resizable analysis table columns.
    pub col_size: f32,
    pub col_ratio: f32,
    pub col_count: f32,
    pub col_date: f32,
    pub col_type: f32,
    pub col_created: f32,
    pub col_accessed: f32,
    /// Bit mask of visible columns (bit = `ColumnId as u32`). The name column
    /// is always drawn and therefore has no bit.
    pub col_visible: u32,
    /// Last window placement; `window_maximized` records the zoom state.
    pub window_x: f32,
    pub window_y: f32,
    pub window_w: f32,
    pub window_h: f32,
    pub window_maximized: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::Dark,
            palette: TreemapPalette::Deep,
            show_list: true,
            show_chart: true,
            last_path: None,
            recent: Vec::new(),
            favorites: Vec::new(),
            exclusions: String::new(),
            saved_filter: String::new(),
            language: 0,
            col_size: 104.0,
            col_ratio: 120.0,
            col_count: 72.0,
            col_date: 120.0,
            col_type: 80.0,
            col_created: 120.0,
            col_accessed: 120.0,
            col_visible: 0x1f,
            window_x: 80.0,
            window_y: 60.0,
            window_w: 1440.0,
            window_h: 900.0,
            window_maximized: false,
        }
    }
}

fn parse_f32(value: &str, fallback: f32, min: f32, max: f32) -> f32 {
    value
        .trim()
        .parse::<f32>()
        .map(|v| v.clamp(min, max))
        .unwrap_or(fallback)
}

/// Column visibility is stored as a bit mask; always keep at least one column.
fn parse_columns(value: &str, fallback: u32) -> u32 {
    let mask = value.trim().parse::<u32>().unwrap_or(fallback).min(0x7f);
    if mask == 0 { fallback } else { mask }
}

/// Directory for settings, resolved from the user's home directory.
/// Kept separate from [`Config::path`] so the platform layout can be tested.
fn config_dir_in(home: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home.join("Library")
            .join("Application Support")
            .join("treesz")
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        home.join(".config").join("treesz")
    }
    #[cfg(windows)]
    {
        home.join("AppData").join("Roaming").join("treesz")
    }
}

#[cfg(windows)]
pub fn config_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|base| base.join("treesz"))
        .or_else(|| std::env::var_os("HOME").map(|home| config_dir_in(Path::new(&home))))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join(".treesz"))
}

#[cfg(not(windows))]
pub fn config_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| config_dir_in(Path::new(&home)))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join(".treesz"))
}

impl Config {
    pub fn remember(&mut self, path: &Path) {
        self.last_path = Some(path.to_owned());
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(8);
    }

    pub fn path() -> PathBuf {
        config_dir().join("config.ini")
    }

    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(Self::path()) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    fn parse(text: &str) -> Self {
        let mut config = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "saved_filter" => config.saved_filter = value.to_owned(),
                "language" => config.language = value.parse::<usize>().unwrap_or(0).min(2),
                "recent" | "favorite" if !value.is_empty() => {
                    let paths = if key == "recent" {
                        &mut config.recent
                    } else {
                        &mut config.favorites
                    };
                    let path = PathBuf::from(value);
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                "exclusions" if crate::exclusions::Rules::parse(value).is_ok() => {
                    config.exclusions = value.to_owned();
                }
                "theme" => config.theme = ThemeChoice::from_str(value),
                "palette" => config.palette = TreemapPalette::from_str(value),
                "show_list" => config.show_list = value.eq_ignore_ascii_case("true"),
                "show_chart" => config.show_chart = value.eq_ignore_ascii_case("true"),
                "last_path" => {
                    if !value.is_empty() {
                        config.last_path = Some(PathBuf::from(value));
                    }
                }
                "col_size" => config.col_size = parse_f32(value, 104.0, 60.0, 260.0),
                "col_ratio" => config.col_ratio = parse_f32(value, 120.0, 70.0, 260.0),
                "col_count" => config.col_count = parse_f32(value, 72.0, 50.0, 180.0),
                "col_date" => config.col_date = parse_f32(value, 120.0, 70.0, 240.0),
                "col_type" => config.col_type = parse_f32(value, 80.0, 50.0, 200.0),
                "col_created" => config.col_created = parse_f32(value, 120.0, 70.0, 240.0),
                "col_accessed" => config.col_accessed = parse_f32(value, 120.0, 70.0, 240.0),
                "columns" => {
                    config.col_visible = parse_columns(value, Self::default().col_visible);
                }
                "window_x" => config.window_x = parse_f32(value, 80.0, -3000.0, 3000.0),
                "window_y" => config.window_y = parse_f32(value, 60.0, -3000.0, 3000.0),
                "window_w" => config.window_w = parse_f32(value, 1440.0, 640.0, 5000.0),
                "window_h" => config.window_h = parse_f32(value, 900.0, 480.0, 4000.0),
                "window_maximized" => config.window_maximized = value.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
        config.recent.truncate(8);
        // Both panels hidden would leave the app apparently empty; keep at
        // least the list available so the UI can always be restored.
        if !config.show_list && !config.show_chart {
            config.show_list = true;
        }
        config
    }

    pub fn save(&self) {
        if let Err(err) = self.try_save() {
            crate::logging::error(format!("保存配置失败：{}", err));
        }
    }

    pub fn try_save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.serialize())
    }

    fn serialize(&self) -> String {
        let mut text = String::from("# TreeSZ settings\n");
        text.push_str(&format!(
            "language={}\nsaved_filter={}\n",
            self.language,
            self.saved_filter.replace(['\r', '\n'], " ")
        ));
        text.push_str(&format!("exclusions={}\n", self.exclusions));
        text.push_str(&format!("theme={}\n", self.theme.as_str()));
        text.push_str(&format!("palette={}\n", self.palette.as_str()));
        text.push_str(&format!("show_list={}\n", self.show_list));
        text.push_str(&format!("show_chart={}\n", self.show_chart));
        for (key, paths) in [("recent", &self.recent), ("favorite", &self.favorites)] {
            for path in paths {
                if let Some(value) = path.to_str().filter(|s| !s.contains(['\r', '\n'])) {
                    text.push_str(&format!("{key}={value}\n"));
                }
            }
        }
        if let Some(path) = &self.last_path
            && !path.to_string_lossy().contains(['\r', '\n'])
        {
            text.push_str(&format!("last_path={}\n", path.display()));
        }
        text.push_str(&format!("col_size={:.0}\n", self.col_size));
        text.push_str(&format!("col_ratio={:.0}\n", self.col_ratio));
        text.push_str(&format!("col_count={:.0}\n", self.col_count));
        text.push_str(&format!("col_date={:.0}\n", self.col_date));
        text.push_str(&format!("col_type={:.0}\n", self.col_type));
        text.push_str(&format!("col_created={:.0}\n", self.col_created));
        text.push_str(&format!("col_accessed={:.0}\n", self.col_accessed));
        text.push_str(&format!("columns={}\n", self.col_visible));
        text.push_str(&format!("window_x={:.0}\n", self.window_x));
        text.push_str(&format!("window_y={:.0}\n", self.window_y));
        text.push_str(&format!("window_w={:.0}\n", self.window_w));
        text.push_str(&format!("window_h={:.0}\n", self.window_h));
        text.push_str(&format!("window_maximized={}\n", self.window_maximized));
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_eight_unique_roots_and_independent_favorites() {
        let mut settings = Config::default();
        settings.favorites.push("归档 = A".into());
        for i in 0..10 {
            settings.remember(&PathBuf::from(format!("root-{i}")));
        }
        settings.remember(Path::new("root-5"));
        let saved = Config::parse(&settings.serialize());
        assert_eq!(saved.recent.len(), 8);
        assert_eq!(saved.recent[0], Path::new("root-5"));
        assert_eq!(saved.recent[1], Path::new("root-9"));
        assert_eq!(saved.favorites, settings.favorites);
        assert_eq!(saved.last_path, Some("root-5".into()));
    }

    #[test]
    fn exclusions_round_trip_and_legacy_defaults() {
        let config = Config {
            exclusions: ".git/;缓存/;*.tmp".into(),
            ..Config::default()
        };
        assert_eq!(
            Config::parse(&config.serialize()).exclusions,
            config.exclusions
        );
        assert!(Config::parse("theme=dark").exclusions.is_empty());
        assert!(Config::parse("exclusions=*").exclusions.is_empty());
    }

    #[test]
    fn parses_theme_choice() {
        assert_eq!(ThemeChoice::from_str("dark"), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::from_str("LIGHT"), ThemeChoice::Light);
        assert_eq!(ThemeChoice::from_str("system"), ThemeChoice::System);
        assert_eq!(ThemeChoice::from_str("unknown"), ThemeChoice::System);
    }

    #[test]
    fn parses_palette() {
        assert_eq!(TreemapPalette::from_str("cool"), TreemapPalette::Cool);
        assert_eq!(TreemapPalette::from_str("DEEP"), TreemapPalette::Deep);
        assert_eq!(TreemapPalette::from_str("?"), TreemapPalette::Deep);
    }

    #[test]
    fn clamps_column_widths() {
        assert_eq!(parse_f32("999", 104.0, 60.0, 260.0), 260.0);
        assert_eq!(parse_f32("abc", 120.0, 70.0, 260.0), 120.0);
    }

    #[test]
    fn parses_column_visibility_mask() {
        assert_eq!(parse_columns("5", 0x7f), 5);
        assert_eq!(parse_columns("999", 0x7f), 0x7f);
        assert_eq!(parse_columns("0", 0x7f), 0x7f);
        assert_eq!(parse_columns("x", 0x7f), 0x7f);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_config_lives_in_application_support() {
        let dir = config_dir_in(Path::new("/Users/alice"));
        assert_eq!(
            dir,
            PathBuf::from("/Users/alice/Library/Application Support/treesz")
        );
        assert_eq!(
            dir.join("config.ini").file_name(),
            Some(std::ffi::OsStr::new("config.ini"))
        );
    }
}
