//! Colour themes, in Ghostty's theme file format (also published by the iTerm2-Color-Schemes
//! collection, so a Ghostty theme file works as is):
//!
//! ```text
//! palette = 0=#26233a
//! background = #191724
//! foreground = #e0def4
//! cursor-color = #e0def4
//! cursor-text = #191724
//! selection-background = #403d52
//! selection-foreground = #e0def4
//! ```
//!
//! Themes come with Conch ([`BUNDLED`]; sources and licences in `themes/THIRD_PARTY.md`) or from files
//! in `~/.config/conch/themes/`, which win over a bundled theme of the same name.

use std::path::Path;

/// An sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    /// Red, 0–255.
    pub r: u8,
    /// Green, 0–255.
    pub g: u8,
    /// Blue, 0–255.
    pub b: u8,
}

/// What a theme sets; anything `None` keeps Conch's default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeColors {
    /// The default background.
    pub background: Option<Color>,
    /// The default foreground.
    pub foreground: Option<Color>,
    /// The cursor.
    pub cursor: Option<Color>,
    /// Text under a block cursor.
    pub cursor_text: Option<Color>,
    /// Behind selected text.
    pub selection_background: Option<Color>,
    /// Selected text.
    pub selection_foreground: Option<Color>,
    /// The 256-colour palette (0–15 are the ANSI colours themes usually set).
    pub palette: [Option<Color>; 256],
}

impl Default for ThemeColors {
    fn default() -> Self {
        Self {
            background: None,
            foreground: None,
            cursor: None,
            cursor_text: None,
            selection_background: None,
            selection_foreground: None,
            palette: [None; 256],
        }
    }
}

/// The themes that come with Conch: name and theme file.
pub const BUNDLED: [(&str, &str); 10] = [
    (
        "Catppuccin Latte",
        include_str!("../themes/Catppuccin Latte"),
    ),
    (
        "Catppuccin Mocha",
        include_str!("../themes/Catppuccin Mocha"),
    ),
    (
        "GitHub Light Default",
        include_str!("../themes/GitHub Light Default"),
    ),
    (
        "GitHub Dark Default",
        include_str!("../themes/GitHub Dark Default"),
    ),
    ("One Half Light", include_str!("../themes/One Half Light")),
    ("One Half Dark", include_str!("../themes/One Half Dark")),
    ("Rose Pine Dawn", include_str!("../themes/Rose Pine Dawn")),
    ("Rose Pine", include_str!("../themes/Rose Pine")),
    ("TokyoNight Day", include_str!("../themes/TokyoNight Day")),
    ("TokyoNight", include_str!("../themes/TokyoNight")),
];

/// The theme that keeps Conch's own colours.
pub const DEFAULT: &str = "default";

/// Reads a theme file. Keys other than the colours are ignored (Ghostty theme files may set other
/// options).
///
/// # Errors
///
/// A message starting with `line N:` for a line that isn't `key = value`, a colour that isn't
/// `#rrggbb` (or `rrggbb`), or a palette index outside 0–255.
pub fn parse_theme(text: &str) -> Result<ThemeColors, String> {
    let mut theme = ThemeColors::default();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |problem: String| format!("line {}: {problem}", number + 1);
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| at(format!("expected `key = value`, found {line:?}")))?;
        let (key, value) = (key.trim(), value.trim());
        let slot = match key {
            "background" => &mut theme.background,
            "foreground" => &mut theme.foreground,
            "cursor-color" => &mut theme.cursor,
            "cursor-text" => &mut theme.cursor_text,
            "selection-background" => &mut theme.selection_background,
            "selection-foreground" => &mut theme.selection_foreground,
            "palette" => {
                let (index, color) = value.split_once('=').ok_or_else(|| {
                    at(format!("expected `palette = N=#rrggbb`, found {value:?}"))
                })?;
                let index: usize =
                    index
                        .trim()
                        .parse()
                        .ok()
                        .filter(|&i| i < 256)
                        .ok_or_else(|| {
                            at(format!("palette index {:?} isn't 0 to 255", index.trim()))
                        })?;
                theme.palette[index] = Some(parse_color(color.trim()).map_err(at)?);
                continue;
            }
            _ => continue,
        };
        *slot = Some(parse_color(value).map_err(at)?);
    }
    Ok(theme)
}

/// `#rrggbb` or `rrggbb`.
fn parse_color(value: &str) -> Result<Color, String> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    let channel = |range: std::ops::Range<usize>| {
        hex.get(range)
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
    };
    match (hex.len(), channel(0..2), channel(2..4), channel(4..6)) {
        (6, Some(r), Some(g), Some(b)) if hex.is_ascii() => Ok(Color { r, g, b }),
        _ => Err(format!("expected a colour like #1a2b3c, found {value:?}")),
    }
}

/// The theme called `name`: [`DEFAULT`] (no colours of its own), a file of that name in
/// `themes_dir` (if given), or a bundled theme (any letter case).
///
/// # Errors
///
/// If there's no such theme (the message lists the bundled ones), the name could point outside
/// the themes folder, or the theme file can't be read or parsed.
pub fn find_theme(name: &str, themes_dir: Option<&Path>) -> Result<ThemeColors, String> {
    if name.eq_ignore_ascii_case(DEFAULT) {
        return Ok(ThemeColors::default());
    }
    // Only a plain file name: nothing that could reach outside the themes folder.
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', '\0'])
        || name.chars().any(char::is_control)
    {
        return Err(format!("{name:?} isn't a valid theme name"));
    }
    if let Some(dir) = themes_dir {
        let path = dir.join(name);
        if path.is_file() {
            let text = std::fs::read_to_string(&path)
                .map_err(|err| format!("theme \"{name}\" ({}): {err}", path.display()))?;
            return parse_theme(&text).map_err(|err| format!("theme \"{name}\": {err}"));
        }
    }
    if let Some((_, text)) = BUNDLED
        .iter()
        .find(|(bundled, _)| bundled.eq_ignore_ascii_case(name))
    {
        return parse_theme(text).map_err(|err| format!("theme \"{name}\": {err}"));
    }
    let names: Vec<&str> = BUNDLED.iter().map(|(bundled, _)| *bundled).collect();
    Err(format!(
        "there's no theme named \"{name}\" (bundled: {}; or a file in the themes folder)",
        names.join(", ")
    ))
}
