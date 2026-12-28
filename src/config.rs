use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_BACK, VK_DOWN, VK_F1, VK_LEFT, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
    VK_OEM_3,
};

/// Persisted user configuration. Loaded from / created at
/// `%APPDATA%\hyperswitch\config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Require Ctrl to be held as part of the activation hyperkey.
    pub hold_ctrl: bool,
    /// Require Alt to be held as part of the activation hyperkey.
    pub hold_alt: bool,
    /// Require Win to be held as part of the activation hyperkey.
    pub hold_win: bool,
    /// Require Shift to be held as part of the activation hyperkey.
    pub hold_shift: bool,
    /// Single key that can be held instead of the modifiers above (e.g. "F13").
    /// Empty means modifiers only.
    pub hold_key: String,
    /// Name of the key that advances the selection (e.g. "Tab").
    pub cycle_key: String,
    /// Name of the modifier that reverses cycling direction (e.g. "Shift").
    pub reverse_modifier: String,
    /// Whole-window opacity, 0 (transparent) - 255 (opaque).
    pub opacity: u8,
    /// Icon edge length in pixels.
    pub icon_size: i32,
    /// When true, only show windows on the monitor currently under the mouse
    /// cursor (and the overlay appears on that monitor).
    pub current_monitor_only: bool,
    /// When true, draw the selected window's title below the icon row.
    pub show_title: bool,
    /// When true, register a logon scheduled task to start Hyperswitch.
    pub run_on_startup: bool,
    /// When true, check GitHub for a newer release on startup and prompt to update.
    pub auto_check_updates: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hold_ctrl: false,
            hold_alt: true,
            hold_win: false,
            hold_shift: false,
            hold_key: String::new(),
            cycle_key: "Tab".to_string(),
            reverse_modifier: "Shift".to_string(),
            opacity: 235,
            icon_size: 64,
            current_monitor_only: true,
            show_title: true,
            run_on_startup: false,
            auto_check_updates: true,
        }
    }
}

impl Config {
    /// Directory holding the config file.
    pub fn config_dir() -> PathBuf {
        let mut dir = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        dir.push("hyperswitch");
        dir
    }

    /// Full path to `config.toml`.
    pub fn config_path() -> PathBuf {
        let mut p = Self::config_dir();
        p.push("config.toml");
        p
    }

    /// Load config from disk, creating a default file if it does not exist.
    /// A file that cannot be read or parsed is an error, not defaults: the
    /// caller must not act on settings the user did not choose.
    pub fn load_or_create() -> io::Result<Config> {
        Self::load_or_create_at(&Self::config_path())
    }

    fn load_or_create_at(path: &Path) -> io::Result<Config> {
        match Self::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let cfg = Config::default();
                let _ = cfg.save_at(path);
                Ok(cfg)
            }
            result => result,
        }
    }

    fn read(path: &Path) -> io::Result<Config> {
        let text = std::fs::read_to_string(path)?;
        toml::from_str::<Config>(&text)
            .map(Config::sanitized)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Write the current config to disk. Refuses to replace a file it cannot
    /// read, so a typo never costs the user their other settings.
    pub fn save(&self) -> io::Result<()> {
        self.save_at(&Self::config_path())
    }

    fn save_at(&self, path: &Path) -> io::Result<()> {
        match Self::read(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        std::fs::write(path, text)
    }

    /// Clamp / repair any out-of-range fields.
    fn sanitized(mut self) -> Config {
        if self.icon_size < 16 {
            self.icon_size = 16;
        }
        if self.icon_size > 256 {
            self.icon_size = 256;
        }
        self
    }

    /// Virtual key code for the configured cycle key.
    pub fn cycle_vk(&self) -> VIRTUAL_KEY {
        key_name_to_vk(&self.cycle_key).unwrap_or(VK_TAB)
    }

    /// Virtual key code for the alternative hold key, if one is configured.
    pub fn hold_vk(&self) -> Option<VIRTUAL_KEY> {
        key_name_to_vk(&self.hold_key)
    }
}

/// Map a friendly key name to a Win32 virtual key code.
/// Supports single letters/digits and a handful of named keys.
pub fn key_name_to_vk(name: &str) -> Option<VIRTUAL_KEY> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Single ASCII letter or digit maps directly to its VK (uppercased).
    if trimmed.chars().count() == 1 {
        let c = trimmed.chars().next().unwrap().to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            return Some(VIRTUAL_KEY(c as u16));
        }
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(n) = lower.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
        return (1..=24).contains(&n).then(|| VIRTUAL_KEY(VK_F1.0 + n - 1));
    }

    let name = match lower.as_str() {
        "back" => "backspace",
        "backtick" | "tilde" => "grave",
        name => name,
    };
    NAMED_KEYS
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|&(_, vk)| vk)
}

const NAMED_KEYS: [(&str, VIRTUAL_KEY); 8] = [
    ("Tab", VK_TAB),
    ("Space", VK_SPACE),
    ("Backspace", VK_BACK),
    ("Left", VK_LEFT),
    ("Right", VK_RIGHT),
    ("Up", VK_UP),
    ("Down", VK_DOWN),
    ("Grave", VK_OEM_3),
];

/// The name [`key_name_to_vk`] knows a key by, if it supports that key.
pub fn vk_to_key_name(vk: VIRTUAL_KEY) -> Option<String> {
    if let Some((name, _)) = NAMED_KEYS.iter().find(|(_, key)| *key == vk) {
        return Some(name.to_string());
    }
    let function_key = vk.0.wrapping_sub(VK_F1.0).wrapping_add(1);
    if (1..=24).contains(&function_key) {
        return Some(format!("F{function_key}"));
    }
    let c = char::from(u8::try_from(vk.0).ok()?);
    (c.is_ascii_digit() || c.is_ascii_uppercase()).then(|| c.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> PathBuf {
        let name = format!("hyperswitch-test-{}-{name}", std::process::id());
        std::env::temp_dir().join(name).join("config.toml")
    }

    #[test]
    fn a_broken_file_is_reported_and_never_overwritten() {
        let path = temp_file("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let typo: &[u8] = b"run_on_startup = true\nicon_size = 6x4\n";
        let not_utf8: &[u8] = b"run_on_startup = true\n# \xff\n";

        for bytes in [typo, not_utf8] {
            std::fs::write(&path, bytes).unwrap();
            assert!(Config::load_or_create_at(&path).is_err());
            assert!(Config::default().save_at(&path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn function_keys_are_recognised() {
        assert_eq!(key_name_to_vk("F1"), Some(VK_F1));
        assert_eq!(key_name_to_vk(" f24 "), Some(VIRTUAL_KEY(0x87)));
        assert_eq!(key_name_to_vk("F0"), None);
        assert_eq!(key_name_to_vk("F25"), None);
        assert_eq!(key_name_to_vk("F"), Some(VIRTUAL_KEY(b'F' as u16)));
        assert_eq!(Config::default().hold_vk(), None);
    }

    #[test]
    fn every_supported_key_survives_a_round_trip() {
        let names: Vec<String> = (0..=0xFF).filter_map(|vk| vk_to_key_name(VIRTUAL_KEY(vk))).collect();
        assert_eq!(names.len(), 26 + 10 + 24 + NAMED_KEYS.len());
        for name in names {
            let vk = key_name_to_vk(&name).unwrap();
            assert_eq!(vk_to_key_name(vk), Some(name));
        }
        assert_eq!(key_name_to_vk("tilde"), Some(VK_OEM_3));
    }

    #[test]
    fn a_missing_file_is_created_and_can_be_changed() {
        let path = temp_file("missing");
        let mut cfg = Config::load_or_create_at(&path).unwrap();
        assert!(!cfg.run_on_startup);

        cfg.run_on_startup = true;
        cfg.save_at(&path).unwrap();
        assert!(Config::load_or_create_at(&path).unwrap().run_on_startup);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
