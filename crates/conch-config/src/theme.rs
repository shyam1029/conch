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

/// The largest theme file read (theme files are about 1 KB).
pub const MAX_THEME_BYTES: u64 = 64 * 1024;

/// How much of a bad line an error quotes.
const QUOTED_CHARS: usize = 60;

/// Reads a theme file. Keys other than the colours are ignored (Ghostty theme files may set other
/// options). Values may be quoted; an empty value, or `cell-foreground` / `cell-background` (which
/// Ghostty allows for the cursor and selection), leaves the colour to Conch's default.
///
/// # Errors
///
/// A message starting with `line N:` for a line that isn't `key = value`, a colour that isn't
/// `#rrggbb` or `#rgb` (the `#` is optional), or a palette index outside 0–255.
pub fn parse_theme(text: &str) -> Result<ThemeColors, String> {
    let mut theme = ThemeColors::default();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |problem: String| format!("line {}: {problem}", number + 1);
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| at(format!("expected `key = value`, found {}", quote(line))))?;
        let (key, value) = (key.trim(), unquote(value.trim()));
        let slot = match key {
            "background" => &mut theme.background,
            "foreground" => &mut theme.foreground,
            "cursor-color" => &mut theme.cursor,
            "cursor-text" => &mut theme.cursor_text,
            "selection-background" => &mut theme.selection_background,
            "selection-foreground" => &mut theme.selection_foreground,
            "palette" => {
                let (index, color) = value.split_once('=').ok_or_else(|| {
                    at(format!(
                        "expected `palette = N=#rrggbb`, found {}",
                        quote(value)
                    ))
                })?;
                let index: usize =
                    index
                        .trim()
                        .parse()
                        .ok()
                        .filter(|&i| i < 256)
                        .ok_or_else(|| {
                            at(format!(
                                "palette index {} isn't 0 to 255",
                                quote(index.trim())
                            ))
                        })?;
                theme.palette[index] = parse_color(unquote(color.trim())).map_err(at)?;
                continue;
            }
            _ => continue,
        };
        *slot = parse_color(value).map_err(at)?;
    }
    Ok(theme)
}

/// A value without surrounding quotes (`"…"` or `'…'`).
fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}

/// `text` for an error message: quoted, escaped, and shortened.
fn quote(text: &str) -> String {
    let short: String = text.chars().take(QUOTED_CHARS).collect();
    let ellipsis = if short.len() < text.len() { "…" } else { "" };
    format!("\"{}{ellipsis}\"", short.escape_debug())
}

/// `#rrggbb`, `#rgb` (each without `#` too), or no colour of the theme's own: empty,
/// `cell-foreground` or `cell-background`.
fn parse_color(value: &str) -> Result<Option<Color>, String> {
    if value.is_empty() || value == "cell-foreground" || value == "cell-background" {
        return Ok(None);
    }
    let hex = value.strip_prefix('#').unwrap_or(value);
    let digits: Option<Vec<u8>> = hex
        .chars()
        .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
        .collect();
    let color = match digits.as_deref() {
        Some(&[r, g, b]) => Some(Color {
            r: r * 17,
            g: g * 17,
            b: b * 17,
        }),
        Some(&[r1, r0, g1, g0, b1, b0]) => Some(Color {
            r: r1 * 16 + r0,
            g: g1 * 16 + g0,
            b: b1 * 16 + b0,
        }),
        _ => None,
    };
    color
        .map(Some)
        .ok_or_else(|| format!("expected a colour like #1a2b3c, found {}", quote(value)))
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
            let text = read_theme_file(&path)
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

/// Reads a theme file of at most [`MAX_THEME_BYTES`].
fn read_theme_file(path: &Path) -> Result<String, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let mut text = String::new();
    file.take(MAX_THEME_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|err| err.to_string())?;
    if text.len() as u64 > MAX_THEME_BYTES {
        return Err(format!("too large (over {} KB)", MAX_THEME_BYTES / 1024));
    }
    Ok(text)
}
