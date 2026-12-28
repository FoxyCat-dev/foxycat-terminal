//! `terminal.toml` schema, defaults, validation, and keybinding chord parsing
//! (`SPEC-TERM-001` FR-TERM-011/016, `SPEC-CFG-001`, `SPEC-WM-001` FR-WM-020).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use foxycat_config::{
    Component, ConfigSchema, Constraint, LoadOptions, Loaded, load, load_and_log,
};
use foxycat_ui::theme::Theme as FoxyTheme;
use serde::{Deserialize, Serialize};

pub const KNOWN_ACTIONS: [&str; 13] = [
    "new_tab",
    "close_pane",
    "next_tab",
    "previous_tab",
    "split_right",
    "split_down",
    "focus_pane_left",
    "focus_pane_right",
    "focus_pane_up",
    "focus_pane_down",
    "toggle_pane_zoom",
    "copy",
    "paste",
];

pub const DEFAULT_KEYBINDINGS: [(&str, &str); 13] = [
    ("new_tab", "Ctrl+Shift+T"),
    ("close_pane", "Ctrl+Shift+W"),
    ("next_tab", "Ctrl+Page_Down"),
    ("previous_tab", "Ctrl+Page_Up"),
    ("split_right", "Ctrl+Shift+D"),
    ("split_down", "Ctrl+Shift+E"),
    ("focus_pane_left", "Ctrl+Shift+Left"),
    ("focus_pane_right", "Ctrl+Shift+Right"),
    ("focus_pane_up", "Ctrl+Shift+Up"),
    ("focus_pane_down", "Ctrl+Shift+Down"),
    ("toggle_pane_zoom", "Ctrl+Shift+Z"),
    ("copy", "Ctrl+Shift+C"),
    ("paste", "Ctrl+Shift+V"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    pub font: FontConfig,
    pub scrollback: ScrollbackConfig,
    pub cursor: CursorConfig,
    pub input: InputConfig,
    pub colors: ColorsConfig,
    pub keybindings: BTreeMap<String, String>,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            font: FontConfig::default(),
            scrollback: ScrollbackConfig::default(),
            cursor: CursorConfig::default(),
            input: InputConfig::default(),
            colors: ColorsConfig::default(),
            keybindings: default_keybindings(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    pub family: String,
    pub size: f32,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            family: FoxyTheme::default().typography.font_family_mono,
            size: 12.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScrollbackConfig {
    pub lines: usize,
}

impl Default for ScrollbackConfig {
    fn default() -> Self {
        Self { lines: 10_000 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorConfig {
    pub style: String,
    pub blink: bool,
}

impl Default for CursorConfig {
    fn default() -> Self {
        Self {
            style: "block".to_owned(),
            blink: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputConfig {
    pub alt_sends_escape: bool,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            alt_sends_escape: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorsConfig {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub cursor: Option<String>,
}

pub fn default_keybindings() -> BTreeMap<String, String> {
    DEFAULT_KEYBINDINGS
        .iter()
        .map(|(action, chord)| ((*action).to_owned(), (*chord).to_owned()))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChordModifiers {
    pub super_key: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: ChordModifiers,
    pub key: String,
}

impl Chord {
    pub fn normalized(&self) -> String {
        let mut parts = Vec::new();
        if self.modifiers.super_key {
            parts.push("Super");
        }
        if self.modifiers.ctrl {
            parts.push("Ctrl");
        }
        if self.modifiers.alt {
            parts.push("Alt");
        }
        if self.modifiers.shift {
            parts.push("Shift");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// Matches a name/key string such as `T`, `Page_Down`, or `Left` with
    /// case-insensitive ASCII comparison (xkbcommon keysym names).
    pub fn matches_key(&self, key_name: &str) -> bool {
        self.key.eq_ignore_ascii_case(key_name)
    }
}

/// Parses a chord per FR-TERM-016 / FR-WM-020: case-insensitive modifiers
/// `Super`, `Ctrl`, `Alt`, `Shift`; at least one of `Super`/`Ctrl`/`Alt`;
/// non-empty key name at the end.
pub fn parse_chord(chord: &str) -> Result<Chord, String> {
    let mut parts: Vec<&str> = chord.split('+').collect();
    if parts.len() < 2 {
        return Err("chord must contain at least one modifier and a key".to_owned());
    }
    let key = parts.pop().expect("at least two parts");
    if key.is_empty() || key.chars().any(char::is_whitespace) {
        return Err("missing or invalid key name".to_owned());
    }
    let mut modifiers = ChordModifiers::default();
    for part in parts {
        if part.is_empty() {
            return Err("empty modifier in chord".to_owned());
        }
        match part.to_ascii_lowercase().as_str() {
            "super" => {
                if modifiers.super_key {
                    return Err("duplicate modifier \"Super\"".to_owned());
                }
                modifiers.super_key = true;
            }
            "ctrl" => {
                if modifiers.ctrl {
                    return Err("duplicate modifier \"Ctrl\"".to_owned());
                }
                modifiers.ctrl = true;
            }
            "alt" => {
                if modifiers.alt {
                    return Err("duplicate modifier \"Alt\"".to_owned());
                }
                modifiers.alt = true;
            }
            "shift" => {
                if modifiers.shift {
                    return Err("duplicate modifier \"Shift\"".to_owned());
                }
                modifiers.shift = true;
            }
            _ => return Err(format!("unknown modifier \"{part}\"")),
        }
    }
    if !(modifiers.super_key || modifiers.ctrl || modifiers.alt) {
        return Err("chord requires at least one of Super, Ctrl, or Alt".to_owned());
    }
    Ok(Chord {
        modifiers,
        key: key.to_owned(),
    })
}

/// Parses an exact `#RRGGBB` color string into `(r, g, b)`.
pub fn parse_hex_rgb(value: &str) -> Result<(u8, u8, u8), String> {
    let hex = value
        .strip_prefix('#')
        .ok_or_else(|| "color must start with '#'".to_owned())?;
    if hex.len() != 6 || !hex.is_ascii() {
        return Err("color must be #RRGGBB".to_owned());
    }
    let parse = |range: std::ops::Range<usize>| {
        u8::from_str_radix(&hex[range], 16).map_err(|_| "invalid hex color".to_owned())
    };
    Ok((parse(0..2)?, parse(2..4)?, parse(4..6)?))
}

impl ConfigSchema for TerminalConfig {
    const COMPONENT: Component = Component::Terminal;

    fn validate(&self) -> Vec<Constraint> {
        let mut issues = Vec::new();
        if self.font.family.trim().is_empty() {
            issues.push(Constraint::error("font.family", "must not be empty"));
        }
        if !self.font.size.is_finite() || !(6.0..=48.0).contains(&self.font.size) {
            issues.push(Constraint::error(
                "font.size",
                "must be a finite number between 6.0 and 48.0",
            ));
        }
        if self.scrollback.lines > 100_000 {
            issues.push(Constraint::error(
                "scrollback.lines",
                "must be between 0 and 100000",
            ));
        }
        if !matches!(self.cursor.style.as_str(), "block" | "beam" | "underline") {
            issues.push(Constraint::error(
                "cursor.style",
                "must be \"block\", \"beam\", or \"underline\"",
            ));
        }
        for (name, value) in [
            ("colors.foreground", self.colors.foreground.as_deref()),
            ("colors.background", self.colors.background.as_deref()),
            ("colors.cursor", self.colors.cursor.as_deref()),
        ] {
            if let Some(value) = value
                && let Err(message) = parse_hex_rgb(value)
            {
                issues.push(Constraint::error(name, message));
            }
        }

        let known: BTreeSet<&str> = KNOWN_ACTIONS.into_iter().collect();
        let mut chords: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (action, chord) in &self.keybindings {
            if !known.contains(action.as_str()) {
                issues.push(Constraint::warning(
                    format!("keybindings.{action}"),
                    "unknown action (ignored)",
                ));
                continue;
            }
            if chord.is_empty() {
                continue;
            }
            match parse_chord(chord) {
                Ok(parsed) => chords
                    .entry(parsed.normalized())
                    .or_default()
                    .push(action.as_str()),
                Err(message) => {
                    issues.push(Constraint::error(format!("keybindings.{action}"), message))
                }
            }
        }
        for (chord, actions) in chords {
            if actions.len() > 1 {
                issues.push(Constraint::error(
                    "keybindings",
                    format!(
                        "duplicate chord \"{chord}\" bound to: {}",
                        actions.join(", ")
                    ),
                ));
            }
        }
        issues
    }
}

/// Loads `terminal.toml` from system and user layers and logs diagnostics.
pub fn load_terminal_config() -> TerminalConfig {
    let options = LoadOptions::for_schema::<TerminalConfig>();
    load_and_log(&options).config
}

/// Loads configuration without logging, for tests and explicit callers.
pub fn load_terminal_config_from(options: &LoadOptions) -> Loaded<TerminalConfig> {
    load::<TerminalConfig>(options)
}

/// Loads system/user layers rooted under explicit directories (used by tests).
pub fn load_terminal_config_at(system_dir: &Path, user_dir: &Path) -> Loaded<TerminalConfig> {
    let options = LoadOptions::new(Component::Terminal)
        .with_system_dir(system_dir)
        .with_user_config_dir(user_dir);
    load::<TerminalConfig>(&options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxycat_config::Severity;
    use std::fs;
    use std::path::PathBuf;

    fn options(root: &Path) -> LoadOptions {
        LoadOptions::new(Component::Terminal)
            .with_system_dir(root.join("etc"))
            .with_xdg_config_home(root.join("config"))
    }

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// REQ: FR-TERM-011/016 — defaults match the theme mono family, ranges,
    /// cursor/input/color defaults, and all 13 keybinding actions.
    #[test]
    fn defaults_are_stable() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load_terminal_config_from(&options(dir.path()));
        assert!(!loaded.has_errors());
        assert!(loaded.diagnostics.is_empty());
        let config = loaded.config;
        assert_eq!(
            config.font.family,
            FoxyTheme::default().typography.font_family_mono
        );
        assert_eq!(config.font.size, 12.0);
        assert_eq!(config.scrollback.lines, 10_000);
        assert_eq!(config.cursor.style, "block");
        assert!(!config.cursor.blink);
        assert!(config.input.alt_sends_escape);
        assert_eq!(config.keybindings.len(), 13);
        for action in KNOWN_ACTIONS {
            assert_eq!(
                config.keybindings.get(action),
                Some(
                    &DEFAULT_KEYBINDINGS
                        .iter()
                        .find(|(name, _)| *name == action)
                        .unwrap()
                        .1
                        .to_owned()
                )
            );
        }
    }

    /// REQ: FR-TERM-011 — valid system/user overrides load and merge over
    /// defaults; colors accept #RRGGBB.
    #[test]
    fn valid_overrides_merge() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            &root.join("etc/terminal.toml"),
            "[font]\nfamily = \"monospace\"\nsize = 16.0\n[scrollback]\nlines = 20000\n[cursor]\nstyle = \"beam\"\nblink = true\n[input]\nalt_sends_escape = false\n[colors]\nforeground = \"#eeeeee\"\nbackground = \"#101010\"\ncursor = \"#ff8a00\"\n[keybindings]\nnew_tab = \"Ctrl+Shift+N\"\n",
        );
        write(
            &root.join("config/foxycat/terminal.toml"),
            "[font]\nsize = 14.0\n[keybindings]\nnew_tab = \"\"\n",
        );
        let loaded = load_terminal_config_from(&options(root));
        assert!(!loaded.has_errors());
        assert_eq!(loaded.config.font.family, "monospace");
        assert_eq!(loaded.config.font.size, 14.0);
        assert_eq!(loaded.config.scrollback.lines, 20_000);
        assert_eq!(loaded.config.cursor.style, "beam");
        assert!(loaded.config.cursor.blink);
        assert!(!loaded.config.input.alt_sends_escape);
        assert_eq!(loaded.config.colors.foreground.as_deref(), Some("#eeeeee"));
        assert_eq!(loaded.config.keybindings["new_tab"], "");
    }

    /// REQ: FR-TERM-011 — invalid ranges/enums/colors fall back to defaults
    /// with diagnostics and unknown keys warn.
    #[test]
    fn rejects_invalid_values_and_warns_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            &root.join("etc/terminal.toml"),
            "[font]\nsize = 100.0\n[scrollback]\nlines = 200000\n[cursor]\nstyle = \"star\"\n[colors]\nforeground = \"red\"\nmystery = 1\n",
        );
        let loaded = load_terminal_config_from(&options(root));
        assert!(loaded.used_defaults);
        assert_eq!(loaded.config, TerminalConfig::default());
        assert!(loaded.errors().any(|d| {
            d.severity == Severity::Error && d.key_path.as_deref() == Some("font.size")
        }));
        assert!(
            loaded
                .errors()
                .any(|d| { d.key_path.as_deref() == Some("scrollback.lines") })
        );
        assert!(
            loaded
                .errors()
                .any(|d| { d.key_path.as_deref() == Some("cursor.style") })
        );
        assert!(
            loaded
                .errors()
                .any(|d| { d.key_path.as_deref() == Some("colors.foreground") })
        );
        assert!(
            loaded
                .warnings()
                .any(|d| { d.key_path.as_deref() == Some("colors.mystery") })
        );
    }

    /// REQ: FR-TERM-011/016 — invalid, duplicate, and unknown keybinding
    /// chords are reported; empty strings disable actions.
    #[test]
    fn validates_keybindings() {
        let mut config = TerminalConfig::default();
        config
            .keybindings
            .insert("unknown_action".to_owned(), "Ctrl+X".to_owned());
        config
            .keybindings
            .insert("new_tab".to_owned(), "T".to_owned());
        config
            .keybindings
            .insert("split_right".to_owned(), "shift+ctrl+d".to_owned());
        config
            .keybindings
            .insert("split_down".to_owned(), "ctrl+shift+d".to_owned());
        config.keybindings.insert("copy".to_owned(), "".to_owned());
        let issues = config.validate();
        assert!(issues.iter().any(|issue| {
            issue.severity == Severity::Warning
                && issue.key_path.as_deref() == Some("keybindings.unknown_action")
        }));
        assert!(issues.iter().any(|issue| {
            issue.severity == Severity::Error
                && issue.key_path.as_deref() == Some("keybindings.new_tab")
        }));
        assert!(issues.iter().any(|issue| {
            issue.severity == Severity::Error
                && issue.key_path.as_deref() == Some("keybindings")
                && issue.message.contains("duplicate")
        }));
        assert!(
            !issues
                .iter()
                .any(|issue| { issue.key_path.as_deref() == Some("keybindings.copy") })
        );

        assert!(parse_chord("Ctrl+Ctrl+A").is_err());
        assert!(parse_chord("Shift+A").is_err());
        assert!(parse_chord("Meta+A").is_err());
        assert!(parse_chord("Ctrl+").is_err());
        assert!(parse_chord("Ctrl+Page_Down").is_ok());
        assert_eq!(parse_hex_rgb("#FF8A1F").unwrap(), (0xff, 0x8a, 0x1f));
        assert!(parse_hex_rgb("#fff").is_err());
        assert!(parse_hex_rgb("FF8A1F").is_err());
    }

    /// REQ: FR-TERM-011 — explicit system/user dirs load the pinned component
    /// file (`terminal.toml`).
    #[test]
    fn loads_from_explicit_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let system = root.join("etc/foxycat");
        let user = root.join("config/foxycat");
        write(&system.join("terminal.toml"), "[cursor]\nblink = true\n");
        let loaded = load_terminal_config_at(&system, &user);
        assert!(loaded.config.cursor.blink);
        assert_eq!(
            options(PathBuf::from(root).as_path())
                .component()
                .config_file_name(),
            "terminal.toml"
        );
    }
}
