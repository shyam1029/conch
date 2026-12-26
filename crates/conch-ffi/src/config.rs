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
/// Where user theme files are (`themes/` next to the config file), once a config was loaded.
static THEMES_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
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

fn store(config: Config) {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Some(config);
}

/// Where the config file is for this process (`$XDG_CONFIG_HOME` or `~/.config`).
pub fn default_path() -> Option<PathBuf> {
    conch_config::config_path(std::env::vars_os())
}

/// At launch: reads the file (writing the commented defaults if there's none) and applies it.
/// Options with invalid values keep their defaults; the rest apply.
pub fn load_at_launch_from(path: &Path) -> ConfigReport {
    remember_themes_dir(path);
    match load_or_create(path) {
        Ok(loaded) => {
            let report = report(path, &loaded, true);
            store(loaded.config);
            report
        }
        Err(err) => {
            store(Config::default());
            ConfigReport::problem(path, format!("error: {err}; using the defaults"), true)
        }
    }
}

/// After the file changed: applies it only if it has no errors (warnings are fine); otherwise,
/// or if the file is missing or unreadable, the previous settings stay. Never creates the file.
pub fn reload_from(path: &Path) -> ConfigReport {
    remember_themes_dir(path);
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
    let report = report(path, &loaded, applied);
    if applied {
        store(loaded.config);
    }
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

fn report(path: &Path, loaded: &Loaded, applied: bool) -> ConfigReport {
    let mut messages: Vec<String> = loaded.diagnostics.iter().map(ToString::to_string).collect();
    // Only about a font that's now in use: a rejected file changes nothing.
    if applied && let Some(warning) = font_warning(&loaded.config.font_family) {
        messages.push(warning);
    }
    if applied && let Err(problem) = theme_colors(&loaded.config) {
        messages.push(format!("warning: {problem}; using the default colours"));
    }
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

fn remember_themes_dir(path: &Path) {
    let dir = path.parent().map(|folder| folder.join("themes"));
    *THEMES_DIR.lock().unwrap_or_else(PoisonError::into_inner) = dir;
}

/// Tells which system appearance is in effect, for `light:…,dark:…` theme pairs.
pub fn set_dark_appearance(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// The colours of `config`'s theme (the half for the current appearance, for a pair).
///
/// # Errors
///
/// If the theme can't be found or read (see `conch_config::theme::find_theme`).
fn theme_colors(config: &Config) -> Result<ThemeColors, String> {
    let name = match &config.theme {
        Theme::Single(name) => name,
        Theme::Pair { light, dark } => {
            if DARK.load(Ordering::Relaxed) {
                dark
            } else {
                light
            }
        }
    };
    let dir = THEMES_DIR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    find_theme(name, dir.as_deref())
}

/// The current theme's colours, or none (the defaults) if it can't be used.
fn current_theme() -> ThemeColors {
    theme_colors(&current()).unwrap_or_default()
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
