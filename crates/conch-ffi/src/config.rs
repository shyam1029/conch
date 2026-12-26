//! The app's current config: loaded at launch, reloaded when the file changes, read by terminals
//! (when they start and when told to apply it) and by the Swift view.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use conch_config::theme::{Color, ThemeColors, find_theme};
use conch_config::{Config, Loaded, Theme, load, load_or_create};
use conch_core::TerminalSettings;

/// The config in effect; `None` until the first load (the defaults apply then).
static CURRENT: Mutex<Option<Config>> = Mutex::new(None);
/// The theme's colours for each appearance, read when the config was last loaded or reloaded
/// (theme files are read once per load, not per terminal).
static THEMES: Mutex<Option<Themes>> = Mutex::new(None);
/// Whether the system appearance is dark (picks the half of a `light:…,dark:…` theme pair).
static DARK: AtomicBool = AtomicBool::new(false);

/// What a load or reload did, for the app to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReport {
    path: String,
    messages: String,
    has_errors: bool,
    applied: bool,
}

impl ConfigReport {
    /// The config file's path.
    pub fn path(&self) -> String {
        self.path.clone()
    }

    /// Errors and warnings, one per line (empty when the file is fine).
    pub fn messages(&self) -> String {
        self.messages.clone()
    }

    /// Whether something was invalid.
    pub fn has_errors(&self) -> bool {
        self.has_errors
    }

    /// Whether the file's settings are now in effect. A reload of a file with errors (or of a
    /// missing file) leaves the previous settings in effect.
    pub fn applied(&self) -> bool {
        self.applied
    }

    fn problem(path: &Path, message: String, applied: bool) -> Self {
        Self {
            path: path.display().to_string(),
            messages: message,
            has_errors: true,
            applied,
        }
    }
}

/// The config in effect.
pub fn current() -> Config {
    CURRENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

fn store(config: Config, themes: Themes) {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Some(config);
    *THEMES.lock().unwrap_or_else(PoisonError::into_inner) = Some(themes);
}

/// A config's theme colours, for the light and the dark appearance (the same for a single theme).
#[derive(Debug, Clone, Default)]
struct Themes {
    light: ThemeColors,
    dark: ThemeColors,
}

impl Themes {
    /// Reads the theme(s) `config` names, from the `themes` folder next to `config_path` or the
    /// bundled ones. A theme that can't be used gives the default colours and a warning.
    fn resolve(config: &Config, config_path: &Path) -> (Self, Vec<String>) {
        let dir = config_path.parent().map(|folder| folder.join("themes"));
        let mut warnings = Vec::new();
        let mut read = |name: &str| {
            find_theme(name, dir.as_deref()).unwrap_or_else(|problem| {
                warnings.push(format!("warning: {problem}; using the default colours"));
                ThemeColors::default()
            })
        };
        let themes = match &config.theme {
            Theme::Single(name) => {
                let colors = read(name);
                Self {
                    light: colors.clone(),
                    dark: colors,
                }
            }
            Theme::Pair { light, dark } => Self {
                light: read(light),
                dark: read(dark),
            },
        };
        (themes, warnings)
    }
}

/// Where the config file is for this process (`$XDG_CONFIG_HOME` or `~/.config`).
pub fn default_path() -> Option<PathBuf> {
    conch_config::config_path(std::env::vars_os())
}

/// At launch: reads the file (writing the commented defaults if there's none) and applies it.
/// Options with invalid values keep their defaults; the rest apply.
pub fn load_at_launch_from(path: &Path) -> ConfigReport {
    match load_or_create(path) {
        Ok(loaded) => {
            let (themes, warnings) = Themes::resolve(&loaded.config, path);
            let report = report(path, &loaded, true, warnings);
            store(loaded.config, themes);
            report
        }
        Err(err) => {
            store(Config::default(), Themes::default());
            ConfigReport::problem(path, format!("error: {err}; using the defaults"), true)
        }
    }
}

/// After the file changed: applies it only if it has no errors (warnings are fine); otherwise,
/// or if the file is missing or unreadable, the previous settings stay. Never creates the file.
pub fn reload_from(path: &Path) -> ConfigReport {
    // Read once, so the emptiness check and the settings come from the same version of the file.
    let Ok(text) = std::fs::read_to_string(path) else {
        // `load` fails the same way and words the error (naming the file, broken links).
        let message = load(path).err().map_or_else(
            || "error: the file couldn't be read".to_owned(),
            |err| format!("error: {err}"),
        );
        return ConfigReport::problem(path, message, false);
    };
    // Caught half-way through a save, an empty file would reset every setting.
    if text.trim().is_empty() {
        return ConfigReport::problem(path, "error: the file is empty".to_owned(), false);
    }
    let loaded = Config::parse(&text);
    let applied = !loaded.has_errors();
    if !applied {
        return report(path, &loaded, false, Vec::new());
    }
    let (themes, warnings) = Themes::resolve(&loaded.config, path);
    let report = report(path, &loaded, true, warnings);
    store(loaded.config, themes);
    report
}

/// The report when there's no home folder to find the config in. Nothing is read, written or
/// changed (the config in effect stays; before the first load that's the defaults).
pub fn no_home() -> ConfigReport {
    ConfigReport::problem(
        Path::new(""),
        "error: there's no home folder ($HOME) to find the config file in".to_owned(),
        false,
    )
}

/// Writes the commented default file if there's none (for Open Config File after the file was
/// deleted). The config in effect doesn't change.
///
/// # Errors
///
/// If the file can't be created or an existing one can't be read.
pub fn create_if_missing(path: &Path) -> std::io::Result<()> {
    load_or_create(path).map(|_| ())
}

/// `theme_warnings` are about the themes of a file that was applied.
fn report(
    path: &Path,
    loaded: &Loaded,
    applied: bool,
    theme_warnings: Vec<String>,
) -> ConfigReport {
    let mut messages: Vec<String> = loaded.diagnostics.iter().map(ToString::to_string).collect();
    // Only about a font that's now in use: a rejected file changes nothing.
    if applied && let Some(warning) = font_warning(&loaded.config.font_family) {
        messages.push(warning);
    }
    messages.extend(theme_warnings);
    ConfigReport {
        path: path.display().to_string(),
        messages: messages.join("\n"),
        has_errors: loaded.has_errors(),
        applied,
    }
}

/// A warning when `family` can't be used (not installed, or not monospaced): Conch then uses the
/// system's monospaced font.
fn font_warning(family: &str) -> Option<String> {
    conch_font::FontSet::new(family, conch_font::DEFAULT_SIZE_PX)
        .fell_back()
        .then(|| {
            // Long names are shortened so the message stays readable.
            let shown: String = family.chars().take(64).collect();
            let ellipsis = if shown.len() < family.len() {
                "…"
            } else {
                ""
            };
            format!(
                "warning: font-family \"{}{ellipsis}\" isn't installed or isn't monospaced; \
                 using the system's monospaced font",
                shown.escape_debug()
            )
        })
}

/// Tells which system appearance is in effect, for `light:…,dark:…` theme pairs.
pub fn set_dark_appearance(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// The colours of the theme in effect, for the current appearance.
fn current_theme() -> ThemeColors {
    let themes = THEMES.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(themes) = themes.as_ref() else {
        return ThemeColors::default();
    };
    if DARK.load(Ordering::Relaxed) {
        themes.dark.clone()
    } else {
        themes.light.clone()
    }
}

fn rgb(color: Color) -> conch_vt::Rgb {
    conch_vt::Rgb {
        r: color.r,
        g: color.g,
        b: color.b,
    }
}

/// The theme's colours the renderer applies (selection, text under the cursor).
pub fn theme_overrides() -> conch_render::ThemeOverrides {
    let theme = current_theme();
    conch_render::ThemeOverrides {
        selection_background: theme.selection_background.map(rgb),
        selection_foreground: theme.selection_foreground.map(rgb),
        cursor_text: theme.cursor_text.map(rgb),
    }
}

/// The content size, in points, of a new window showing the config's `window-columns` by
/// `window-rows` cells (with its font and padding) at `scale` pixels per point. Rounded up, so the
/// view's pixel size fits exactly that many cells. (The app fits it to the screen.)
pub fn window_content_size(scale: f64) -> crate::WindowSize {
    let config = current();
    let scale = conch_render::sane_scale(scale);
    let cell = conch_font::FontSet::new(&config.font_family, config.font_size * scale).metrics();
    let padding = f64::from(conch_render::padding_px(config.window_padding, scale));
    let points = |cells: u16, cell_px: u32| {
        let px = f64::from(cells) * f64::from(cell_px) + 2.0 * padding;
        // A hair under, so floating-point noise doesn't add a point.
        ((px - 1e-6) / scale).ceil()
    };
    crate::WindowSize {
        width: points(config.window_columns, cell.width),
        height: points(config.window_rows, cell.height),
    }
}

/// `unfocused-split-opacity`.
pub fn unfocused_split_opacity() -> f64 {
    current().unfocused_split_opacity
}

/// The theme's background (for the current appearance) as `0xRRGGBB`, or the built-in black.
pub fn background_rgb() -> u32 {
    let color = current_theme()
        .background
        .map_or(conch_vt::DEFAULT_BACKGROUND, rgb);
    u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)
}

/// `font-ligatures`.
pub fn font_ligatures() -> bool {
    current().font_ligatures
}

/// `copy-on-select`.
pub fn copy_on_select() -> bool {
    current().copy_on_select
}

/// `confirm-paste`.
pub fn confirm_paste() -> bool {
    current().confirm_paste
}

/// The settings a terminal applies itself (see `conch_core::Session::configure`).
pub fn terminal_settings() -> TerminalSettings {
    let config = current();
    let theme = current_theme();
    let mut palette = [None; 256];
    for (slot, color) in palette.iter_mut().zip(theme.palette) {
        *slot = color.map(rgb);
    }
    let colors = conch_vt::TerminalColors {
        foreground: theme.foreground.map(rgb),
        background: theme.background.map(rgb),
        cursor: theme.cursor.map(rgb),
        palette,
    };
    TerminalSettings {
        scrollback_lines: config.scrollback_lines,
        cursor_style: match config.cursor_style {
            conch_config::CursorStyle::Block => conch_vt::CursorStyle::Block,
            conch_config::CursorStyle::Bar => conch_vt::CursorStyle::Bar,
            conch_config::CursorStyle::Underline => conch_vt::CursorStyle::Underline,
        },
        cursor_blink: config.cursor_blink,
        option_as_alt: match config.option_as_alt {
            conch_config::OptionAsAlt::No => conch_vt::OptionAsAlt::No,
            conch_config::OptionAsAlt::Left => conch_vt::OptionAsAlt::Left,
            conch_config::OptionAsAlt::Right => conch_vt::OptionAsAlt::Right,
            conch_config::OptionAsAlt::Both => conch_vt::OptionAsAlt::Both,
        },
        colors,
    }
}
