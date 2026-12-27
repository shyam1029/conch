//! The app's current config: loaded at launch, reloaded when the file changes, read by terminals
//! (when they start and when told to apply it) and by the Swift view.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use conch_config::keys::{Bound, Key};
use conch_config::theme::{Color, ThemeColors, find_theme};
use conch_config::{Config, Loaded, ShellIntegration, Theme, load, load_or_create};
use conch_core::{ClipboardAccess, TerminalSettings};

/// The config in effect; `None` until the first load (the defaults apply then).
static CURRENT: Mutex<Option<Config>> = Mutex::new(None);
/// The theme's colours for each appearance, read when the config was last loaded or reloaded
/// (theme files are read once per load, not per terminal).
static THEMES: Mutex<Option<AllThemes>> = Mutex::new(None);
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

fn store(config: Config, themes: AllThemes) {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Some(config);
    *THEMES.lock().unwrap_or_else(PoisonError::into_inner) = Some(themes);
}

/// A config's theme colours, for the light and the dark appearance (the same for a single theme).
#[derive(Debug, Clone, Default)]
struct Themes {
    light: ThemeColors,
    dark: ThemeColors,
}

/// The top level's themes and those of profiles that set a theme.
#[derive(Debug, Clone, Default)]
struct AllThemes {
    top: Themes,
    profiles: std::collections::HashMap<String, Themes>,
}

impl AllThemes {
    /// Reads the themes `config` names (the top level's and each profile's), from the `themes`
    /// folder next to `config_path` or the bundled ones. A theme that can't be used gives the
    /// default colours and a warning.
    fn resolve(config: &Config, config_path: &Path) -> (Self, Vec<String>) {
        let dir = config_path.parent().map(|folder| folder.join("themes"));
        let mut warnings = Vec::new();
        let mut read = |theme: &Theme, whose: &str| {
            let mut one = |name: &str| {
                find_theme(name, dir.as_deref()).unwrap_or_else(|problem| {
                    warnings.push(format!(
                        "warning: {whose}{problem}; using the default colours"
                    ));
                    ThemeColors::default()
                })
            };
            match theme {
                Theme::Single(name) => {
                    let colors = one(name);
                    Themes {
                        light: colors.clone(),
                        dark: colors,
                    }
                }
                Theme::Pair { light, dark } => Themes {
                    light: one(light),
                    dark: one(dark),
                },
            }
        };
        let top = read(&config.theme, "");
        let profiles = config
            .profiles
            .iter()
            .filter_map(|profile| {
                let theme = profile.theme.as_ref()?;
                let whose = format!("[profile.{}] ", profile.name.escape_debug());
                Some((profile.name.clone(), read(theme, &whose)))
            })
            .collect();
        (Self { top, profiles }, warnings)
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
            let (themes, warnings) = AllThemes::resolve(&loaded.config, path);
            let report = report(path, &loaded, true, warnings);
            store(loaded.config, themes);
            report
        }
        Err(err) => {
            store(Config::default(), AllThemes::default());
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
    let (themes, warnings) = AllThemes::resolve(&loaded.config, path);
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
    if applied {
        messages.extend(profile_warnings(&loaded.config));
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

/// Tells which system appearance is in effect, for `light:…,dark:…` theme pairs.
pub fn set_dark_appearance(dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
}

/// The colours of `profile`'s theme (the top level's if it sets none, or for ""), for the
/// current appearance.
fn current_theme(profile: &str) -> ThemeColors {
    let themes = THEMES.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(themes) = themes.as_ref() else {
        return ThemeColors::default();
    };
    let themes = themes.profiles.get(profile).unwrap_or(&themes.top);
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
pub fn theme_overrides(profile: &str) -> conch_render::ThemeOverrides {
    let theme = current_theme(profile);
    conch_render::ThemeOverrides {
        selection_background: theme.selection_background.map(rgb),
        selection_foreground: theme.selection_foreground.map(rgb),
        cursor_text: theme.cursor_text.map(rgb),
    }
}

/// The content size, in points, of a new window showing the config's `window-columns` by
/// `window-rows` cells (with its font and padding) at `scale` pixels per point. Rounded up, so the
/// view's pixel size fits exactly that many cells, with `profile`'s font ("" for the
/// top-level one). (The app fits it to the screen.)
pub fn window_content_size(scale: f64, profile: &str) -> crate::WindowSize {
    let config = current();
    let scale = conch_render::sane_scale(scale);
    let (family, size, padding) = profile_font(profile);
    let cell = conch_font::FontSet::new(&family, size * scale).metrics();
    let padding = f64::from(conch_render::padding_px(padding, scale));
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

/// The background of `profile`'s theme (for the current appearance) as `0xRRGGBB`, or the
/// built-in black.
pub fn background_rgb(profile: &str) -> u32 {
    let color = current_theme(profile)
        .background
        .map_or(conch_vt::DEFAULT_BACKGROUND, rgb);
    u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)
}

/// `font-ligatures`.
pub fn font_ligatures() -> bool {
    current().font_ligatures
}

/// One bound key, flattened for Swift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEntry {
    modifiers: u8,
    key_code: u16,
    character: String,
    action: String,
    text: String,
}

impl KeyEntry {
    /// The modifiers, as `conch_config::keys`'s bits (⌘ 1, ⌃ 2, ⌥ 4, ⇧ 8).
    pub fn modifiers(&self) -> u8 {
        self.modifiers
    }

    /// A named key's macOS virtual key code, when [`character`](Self::character) is empty.
    pub fn key_code(&self) -> u16 {
        self.key_code
    }

    /// The character the key types without modifiers, or "" for a named key.
    pub fn character(&self) -> String {
        self.character.clone()
    }

    /// The action's name, or "" for a key that sends [`text`](Self::text).
    pub fn action(&self) -> String {
        self.action.clone()
    }

    /// What the key sends to the program, or "".
    pub fn text(&self) -> String {
        self.text.clone()
    }
}

/// The keys in effect for terminals started with `profile` ("" for the top level), an action's
/// preferred key first (see [`Config::key_bindings`]).
pub fn key_bindings(profile: &str) -> Vec<KeyEntry> {
    current()
        .key_bindings(profile)
        .into_iter()
        .map(|(chord, bound)| {
            let (key_code, character) = match chord.key {
                Key::Code(code) => (code, String::new()),
                Key::Char(c) => (0, c.to_string()),
            };
            let (action, text) = match bound {
                Bound::Action(name) => (name.to_owned(), String::new()),
                Bound::Text(text) => (String::new(), text),
            };
            KeyEntry {
                modifiers: chord.modifiers,
                key_code,
                character,
                action,
                text,
            }
        })
        .collect()
}

/// The profiles' names, in the file's order.
pub fn profile_names() -> Vec<String> {
    current()
        .profiles
        .iter()
        .map(|profile| profile.name.clone())
        .collect()
}

/// The profile new terminals use unless one is chosen (`default-profile`), or "" for the
/// top-level settings (also when it names no profile).
pub fn default_profile() -> String {
    let config = current();
    config
        .default_profile
        .as_ref()
        .filter(|name| config.profile(name).is_some())
        .cloned()
        .unwrap_or_default()
}

/// The font family, size (points) and window padding (points) for terminals started with
/// `profile` ("" or an unknown name: the top level's).
pub fn profile_font(profile: &str) -> (String, f64, f64) {
    let config = current();
    let chosen = config.profile(profile);
    let family = chosen
        .and_then(|p| p.font_family.clone())
        .unwrap_or_else(|| config.font_family.clone());
    let size = chosen.and_then(|p| p.font_size).unwrap_or(config.font_size);
    (family, size, config.window_padding)
}

/// Problems with the profiles' settings that only show when they're used: a font that can't be
/// used, a program that can't be found, a folder that isn't there.
fn profile_warnings(config: &Config) -> Vec<String> {
    let mut warnings = Vec::new();
    for profile in &config.profiles {
        let whose = format!("[profile.{}]", profile.name.escape_debug());
        if let Some(warning) = profile.font_family.as_deref().and_then(font_warning) {
            warnings.push(warning.replacen("warning: ", &format!("warning: {whose} "), 1));
        }
        if let Some(program) = profile.command.as_ref().and_then(|words| words.first())
            && resolve_program(program, profile_path(profile)).is_none()
        {
            warnings.push(format!(
                "warning: {whose} `command`: can't find the program \"{}\" (use its full path, \
                 such as /opt/homebrew/bin/fish); the login shell is used instead",
                program.escape_debug()
            ));
        }
        if let Some(folder) = profile.working_directory.as_deref()
            && !expand_home(folder).is_some_and(|folder| folder.is_dir())
        {
            warnings.push(format!(
                "warning: {whose} `working-directory`: there's no folder \"{}\"; the home \
                 folder is used instead",
                folder.escape_debug()
            ));
        }
    }
    warnings
}

/// The `PATH` a profile sets in its `env`, if it does.
fn profile_path(profile: &conch_config::Profile) -> Option<&std::ffi::OsStr> {
    profile
        .env
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, value)| std::ffi::OsStr::new(value.as_str()))
}

/// Where `program` is: a path (`~` for home) if it's an executable file; a bare name looked up
/// on `path` (else Conch's own `PATH`) and then in Homebrew's usual folders, since apps opened
/// from the Finder get a minimal `PATH`.
fn resolve_program(program: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if program.contains('/') {
        // A full path or one from home; a relative one would depend on Conch's own folder.
        if !(program.starts_with('/') || program.starts_with("~/")) {
            return None;
        }
        return expand_home(program).filter(|candidate| is_executable(candidate));
    }
    let path = path
        .map(std::ffi::OsStr::to_owned)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from))
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(program))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The profile's program and its arguments, the program found (see [`resolve_program`]);
/// `None` without a command or if it can't be found.
fn profile_words(profile: &conch_config::Profile) -> Option<Vec<String>> {
    let (program, args) = profile.command.as_ref()?.split_first()?;
    let found = resolve_program(program, profile_path(profile))?;
    let mut words = vec![found.to_string_lossy().into_owned()];
    words.extend(args.iter().cloned());
    Some(words)
}

/// The name of the program a profile runs instead of the login shell (`ssh` for
/// `command = ["ssh", "host"]`), or "" if it runs the login shell (no command, or one that
/// can't be found).
pub fn profile_program(profile: &str) -> String {
    let config = current();
    config
        .profile(profile)
        .and_then(profile_words)
        .and_then(|words| {
            Path::new(&words[0])
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

/// What a terminal started with `profile` runs: the profile's `command` (else the login shell,
/// also when its program can't be found), in its `working-directory` (`~` is the home folder;
/// else the home folder), with its `env`.
pub fn profile_command(profile: &str) -> std::process::Command {
    let config = current();
    let chosen = config.profile(profile);
    let program = chosen
        .and_then(profile_words)
        .and_then(|words| conch_core::program_with(&words, std::env::vars_os()));
    let is_login_shell = program.is_none();
    let mut command = program.unwrap_or_else(conch_core::login_shell);
    if let Some(folder) = chosen
        .and_then(|p| p.working_directory.as_deref())
        .and_then(expand_home)
        .filter(|folder| folder.is_dir())
    {
        command.current_dir(folder);
    }
    for (name, value) in chosen.map_or(&[][..], |p| p.env.as_slice()) {
        command.env(name, value);
    }
    // After the profile's `env`: what it sets is what the shell's own files should see.
    if is_login_shell {
        integrate(&mut command, &config);
    }
    command
}

/// The login shell, with shell integration unless the config turns it off.
pub fn login_shell() -> std::process::Command {
    let mut command = conch_core::login_shell();
    integrate(&mut command, &current());
    command
}

/// Has `command`, a login shell, load Conch's scripts (see `conch_core::inject`), if the config
/// says so and this is the app (not a test or another program without the scripts).
fn integrate(command: &mut std::process::Command, config: &Config) {
    if config.shell_integration == ShellIntegration::Auto
        && let Some(scripts) = std::env::current_exe()
            .ok()
            .and_then(|exe| bundled_scripts(&exe))
    {
        conch_core::inject(command, &scripts, std::env::vars_os());
    }
}

/// The scripts folder of the app bundle `exe` is in (`Contents/Resources/shell-integration`
/// for `Contents/MacOS/<exe>`).
fn bundled_scripts(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent().filter(|folder| folder.ends_with("MacOS"))?;
    let contents = macos
        .parent()
        .filter(|folder| folder.ends_with("Contents"))?;
    Some(contents.join("Resources/shell-integration")).filter(|folder| folder.is_dir())
}

/// `folder` with a leading `~` (alone or followed by `/`) replaced by the home folder.
fn expand_home(folder: &str) -> Option<PathBuf> {
    // Only `~` and `~/…` (not `~user`) mean the home folder.
    let Some(rest) = folder
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
    else {
        return Some(PathBuf::from(folder));
    };
    let rest = rest.trim_start_matches('/');
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join(rest))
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
pub fn terminal_settings(profile: &str) -> TerminalSettings {
    let config = current();
    let theme = current_theme(profile);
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
        clipboard_write: config.clipboard_write == conch_config::ClipboardWrite::Allow,
        clipboard_read: match config.clipboard_read {
            conch_config::ClipboardRead::Ask => ClipboardAccess::Ask,
            conch_config::ClipboardRead::Allow => ClipboardAccess::Allow,
            conch_config::ClipboardRead::Deny => ClipboardAccess::Deny,
        },
        option_as_alt: match config.option_as_alt {
            conch_config::OptionAsAlt::No => conch_vt::OptionAsAlt::No,
            conch_config::OptionAsAlt::Left => conch_vt::OptionAsAlt::Left,
            conch_config::OptionAsAlt::Right => conch_vt::OptionAsAlt::Right,
            conch_config::OptionAsAlt::Both => conch_vt::OptionAsAlt::Both,
        },
        colors,
        command_blocks: config.command_blocks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripts_are_found_only_inside_the_app_bundle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let contents = dir.path().join("Conch.app/Contents");
        let scripts = contents.join("Resources/shell-integration");
        let exe = contents.join("MacOS/Conch");
        assert_eq!(bundled_scripts(&exe), None, "no scripts folder");
        std::fs::create_dir_all(&scripts).expect("folder");
        assert_eq!(bundled_scripts(&exe), Some(scripts));
        assert_eq!(bundled_scripts(&contents.join("debug/conch-test")), None);
    }
}
