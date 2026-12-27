//! Conch's config file, `~/.config/conch/config.toml`: the options, their defaults, and messages
//! (with line and column) for anything wrong in the file.
//!
//! The file is TOML. Each option that is missing or has an invalid value keeps its default, so one
//! invalid value doesn't undo the rest (a file that isn't valid TOML at all, such as one with an
//! unquoted text value, gives all defaults). Whether to apply a file that has errors is up to the
//! caller.
//!
//! ```
//! let loaded = conch_config::Config::parse("font-size = 15\n");
//! assert!(loaded.diagnostics.is_empty());
//! assert!((loaded.config.font_size - 15.0).abs() < f64::EPSILON);
//! ```

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use toml_edit::{Document, Item, Value};

use keys::{ACTIONS, Bound, Chord, KeybindPreset, Keybinds};

pub mod keys;
pub mod theme;

/// The file written on first launch: every option with its default, commented out.
pub const DEFAULT_FILE: &str = include_str!("default-config.toml");

/// Every option, with its value (the defaults are in [`Config::default`]).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an on/off option of the config file"
)]
pub struct Config {
    /// `font-family`: the font family name.
    pub font_family: String,
    /// `font-size`: in points.
    pub font_size: f64,
    /// `theme`: one theme, or one for light and one for dark appearance.
    pub theme: Theme,
    /// `cursor-style`.
    pub cursor_style: CursorStyle,
    /// `cursor-blink`.
    pub cursor_blink: bool,
    /// `scrollback-lines`: lines of history kept per terminal.
    pub scrollback_lines: u32,
    /// `window-padding`: space around the text, in points.
    pub window_padding: f64,
    /// `window-columns`: the width of a new window, in columns.
    pub window_columns: u16,
    /// `window-rows`: the height of a new window, in rows.
    pub window_rows: u16,
    /// `copy-on-select`: copy the selection when the mouse button comes up.
    pub copy_on_select: bool,
    /// `option-as-alt`: which Option keys act as Alt.
    pub option_as_alt: OptionAsAlt,
    /// `confirm-paste`: ask before a multi-line paste that would run as commands.
    pub confirm_paste: bool,
    /// `unfocused-split-opacity`: how visible the panes without focus are, when a tab is split
    /// (1 = not dimmed).
    pub unfocused_split_opacity: f64,
    /// `font-ligatures`: draw the font's ligatures (such as `->` as an arrow) in coding fonts
    /// that have them.
    pub font_ligatures: bool,
    /// `restore-windows`: reopen the windows, tabs and splits (in their folders) at launch.
    pub restore_windows: bool,
    /// `shell-integration`: whether the login shell loads Conch's scripts. It applies to
    /// terminals started afterwards.
    pub shell_integration: ShellIntegration,
    /// `command-blocks`: draw separators, status marks and durations for the shell's commands.
    pub command_blocks: bool,
    /// `notify-after`: notify about a command that took at least this many seconds and
    /// finished out of sight (0 = never).
    pub notify_after: f64,
    /// `program-notifications`: show the notifications programs ask for (OSC 9 / 777).
    pub program_notifications: bool,
    /// `clipboard-write`: whether programs may put text on the clipboard.
    pub clipboard_write: ClipboardWrite,
    /// `clipboard-read`: whether programs may read the clipboard.
    pub clipboard_read: ClipboardRead,
    /// `keybind-preset`: the built-in keys that send text.
    pub keybind_preset: KeybindPreset,
    /// `[keybind]`: the person's own keys (see [`Config::key_bindings`]).
    pub keybinds: Keybinds,
    /// `scrollbar`: whether panes have one.
    pub scrollbar: ScrollbarVisibility,
    /// `default-profile`: the profile new terminals use unless one is chosen.
    pub default_profile: Option<String>,
    /// `[profile.<name>]` sections, in the file's order.
    pub profiles: Vec<Profile>,
}

/// A `[profile.<name>]` section: settings that new terminals started with it use instead of
/// the top-level ones. Anything not set keeps the top-level value.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    /// The section's name (`work` for `[profile.work]`).
    pub name: String,
    /// `font-family`.
    pub font_family: Option<String>,
    /// `font-size`, in points.
    pub font_size: Option<f64>,
    /// `theme`.
    pub theme: Option<Theme>,
    /// `command`: the program and its arguments, instead of the login shell.
    pub command: Option<Vec<String>>,
    /// `working-directory`: where it starts (`~` is the home folder).
    pub working_directory: Option<String>,
    /// `env`: variables to set, in the file's order.
    pub env: Vec<(String, String)>,
    /// `keybind-preset`, in place of the top level's.
    pub keybind_preset: Option<KeybindPreset>,
    /// `[profile.<name>.keybind]`: keys that send text, or `"none"`.
    pub keybinds: Keybinds,
}

impl Config {
    /// The profile called `name`, if there is one.
    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|profile| profile.name == name)
    }

    /// What each bound key does in terminals started with `profile` ("" or an unknown name:
    /// the top level's), an action's preferred key first.
    pub fn key_bindings(&self, profile: &str) -> Vec<(Chord, Bound)> {
        let profile = self.profile(profile);
        keys::resolve(
            self.keybind_preset,
            &self.keybinds,
            profile.and_then(|p| p.keybind_preset),
            profile.map_or(&[], |p| &p.keybinds),
        )
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font_family: "Menlo".to_owned(),
            font_size: 13.0,
            theme: Theme::Single("default".to_owned()),
            cursor_style: CursorStyle::Block,
            cursor_blink: true,
            scrollback_lines: 10_000,
            window_padding: 4.0,
            window_columns: 80,
            window_rows: 24,
            copy_on_select: true,
            option_as_alt: OptionAsAlt::No,
            confirm_paste: true,
            unfocused_split_opacity: 0.85,
            font_ligatures: true,
            restore_windows: true,
            shell_integration: ShellIntegration::Auto,
            command_blocks: true,
            notify_after: 10.0,
            program_notifications: true,
            clipboard_write: ClipboardWrite::Allow,
            clipboard_read: ClipboardRead::Ask,
            keybind_preset: KeybindPreset::NaturalTextEditing,
            keybinds: Vec::new(),
            scrollbar: ScrollbarVisibility::System,
            default_profile: None,
            profiles: Vec::new(),
        }
    }
}

/// `scrollbar`: whether a pane has a scrollbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollbarVisibility {
    /// As macOS's "Show scroll bars" setting says.
    System,
    /// No scrollbar.
    Never,
}

/// The colour theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Theme {
    /// One theme, whatever the system appearance.
    Single(String),
    /// One theme for light appearance and one for dark (`"light:X,dark:Y"`).
    Pair {
        /// Used in light appearance.
        light: String,
        /// Used in dark appearance.
        dark: String,
    },
}

/// The cursor shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorStyle {
    /// A filled cell.
    Block,
    /// A vertical bar before the character.
    Bar,
    /// A line under the character.
    Underline,
}

/// Whether shells report where prompts and commands are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellIntegration {
    /// The login shell loads Conch's script (`"auto"`).
    Auto,
    /// Shells start as they are (`"none"`).
    Disabled,
}

/// Which Option keys act as Alt (Meta) instead of typing special characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionAsAlt {
    /// Neither: Option types characters like `ø`, as everywhere on macOS.
    No,
    /// The left Option key.
    Left,
    /// The right Option key.
    Right,
    /// Both Option keys.
    Both,
}

/// What programs may do when they put text on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardWrite {
    /// They may.
    Allow,
    /// They're refused.
    Deny,
}

/// What programs may do when they ask to read the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardRead {
    /// Ask the person each time.
    Ask,
    /// Give it without asking.
    Allow,
    /// Refuse.
    Deny,
}

/// A parsed file: the resulting config and everything worth telling the person about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The config: the file's valid options, defaults for the rest.
    pub config: Config,
    /// Errors and warnings, in file order.
    pub diagnostics: Vec<Diagnostic>,
}

impl Loaded {
    /// Whether anything in the file was invalid (unknown keys are only warnings).
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }
}

/// Something wrong (or suspicious) in the file, at a place in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// 1-based line; 0 for a problem with the file as a whole.
    pub line: usize,
    /// 1-based column, in characters; 0 for a problem with the file as a whole.
    pub column: usize,
    /// How bad it is.
    pub severity: Severity,
    /// What's wrong, naming the option.
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        if self.line == 0 {
            write!(f, "{kind}: {}", self.message)
        } else {
            write!(f, "{}:{}: {kind}: {}", self.line, self.column, self.message)
        }
    }
}

/// How bad a [`Diagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// An invalid value or a broken file: that option (or the whole file) keeps its default.
    Error,
    /// Probably a mistake (an unknown option), but nothing invalid.
    Warning,
}

impl Config {
    /// Every option name, as written in the file.
    pub const KEYS: [&str; 24] = [
        "font-family",
        "font-size",
        "theme",
        "cursor-style",
        "cursor-blink",
        "scrollback-lines",
        "window-padding",
        "window-columns",
        "window-rows",
        "copy-on-select",
        "option-as-alt",
        "confirm-paste",
        "unfocused-split-opacity",
        "font-ligatures",
        "default-profile",
        "restore-windows",
        "shell-integration",
        "command-blocks",
        "notify-after",
        "program-notifications",
        "clipboard-write",
        "clipboard-read",
        "keybind-preset",
        "scrollbar",
    ];

    /// Reads a config file's text. Invalid options keep their defaults and are reported; a file
    /// that isn't valid TOML gives all defaults and one error.
    pub fn parse(text: &str) -> Loaded {
        let mut config = Self::default();
        let mut diagnostics = Vec::new();
        let document = match Document::parse(text) {
            Ok(document) => document,
            Err(err) => {
                let (line, column) = err
                    .span()
                    .map_or((1, 1), |span| line_column(text, span.start));
                let reason = err.message().lines().next().unwrap_or("").trim().to_owned();
                diagnostics.push(Diagnostic {
                    line,
                    column,
                    severity: Severity::Error,
                    message: format!("not valid TOML: {reason}"),
                });
                return Loaded {
                    config,
                    diagnostics,
                };
            }
        };
        let table = document.as_table();
        let app_keys = app_keys(text, table.get("keybind"));
        for (name, item) in table {
            let key_start = table
                .get_key_value(name)
                .and_then(|(key, _)| key.span())
                .map_or(0, |span| span.start);
            if name == "profile" {
                parse_profiles(
                    text,
                    item,
                    key_start,
                    &app_keys,
                    &mut config.profiles,
                    &mut diagnostics,
                );
                continue;
            }
            if name == "keybind" {
                parse_keybinds(
                    text,
                    item,
                    key_start,
                    None,
                    &mut config.keybinds,
                    &mut diagnostics,
                );
                continue;
            }
            let (severity, start, message) = match config.set(name, item) {
                Ok(true) => continue,
                Ok(false) if item.is_table() || item.is_table_like() => (
                    Severity::Warning,
                    key_start,
                    format!(
                        "`{}` is a section, but Conch's options all go at the top level, \
                         without [sections] (for example `font-size = 13`); ignored",
                        name.escape_debug()
                    ),
                ),
                Ok(false) => (
                    Severity::Warning,
                    key_start,
                    format!("unknown option `{}` (ignored)", name.escape_debug()),
                ),
                Err(problem) => (
                    Severity::Error,
                    item.span().map_or(key_start, |span| span.start),
                    format!("`{name}`: {problem}, found {}", describe(item)),
                ),
            };
            report_at(text, &mut diagnostics, start, severity, message);
        }
        if let Some(name) = &config.default_profile
            && config.profile(name).is_none()
        {
            let start = table
                .get_key_value("default-profile")
                .and_then(|(key, _)| key.span())
                .map_or(0, |span| span.start);
            let (line, column) = line_column(text, start);
            diagnostics.push(Diagnostic {
                line,
                column,
                severity: Severity::Warning,
                message: format!(
                    "`default-profile`: there's no [profile.{}] section; new terminals use the \
                     top-level settings",
                    name.escape_debug()
                ),
            });
        }
        Loaded {
            config,
            diagnostics,
        }
    }

    /// Sets one option from the file: `Ok(false)` if there's no such option, the reason if the
    /// value is invalid.
    fn set(&mut self, name: &str, item: &Item) -> Result<bool, String> {
        match name {
            "font-family" => text(item, "a font family name")?.clone_into(&mut self.font_family),
            "font-size" => self.font_size = number(item, 4.0, 200.0)?,
            "theme" => self.theme = theme(text(item, "a theme name")?)?,
            "cursor-style" => {
                self.cursor_style = choice(
                    item,
                    &[
                        ("block", CursorStyle::Block),
                        ("bar", CursorStyle::Bar),
                        ("underline", CursorStyle::Underline),
                    ],
                )?;
            }
            "cursor-blink" => self.cursor_blink = boolean(item)?,
            "scrollback-lines" => self.scrollback_lines = integer(item, 0, 10_000_000)?,
            "window-padding" => self.window_padding = number(item, 0.0, 100.0)?,
            "window-columns" => self.window_columns = integer(item, 10, 1000)?,
            "window-rows" => self.window_rows = integer(item, 5, 1000)?,
            "copy-on-select" => self.copy_on_select = boolean(item)?,
            "option-as-alt" => {
                self.option_as_alt = choice(
                    item,
                    &[
                        ("no", OptionAsAlt::No),
                        ("left", OptionAsAlt::Left),
                        ("right", OptionAsAlt::Right),
                        ("both", OptionAsAlt::Both),
                    ],
                )?;
            }
            "confirm-paste" => self.confirm_paste = boolean(item)?,
            "unfocused-split-opacity" => self.unfocused_split_opacity = number(item, 0.0, 1.0)?,
            "font-ligatures" => self.font_ligatures = boolean(item)?,
            "restore-windows" => self.restore_windows = boolean(item)?,
            "command-blocks" => self.command_blocks = boolean(item)?,
            "notify-after" => self.notify_after = number(item, 0.0, 86_400.0)?,
            "program-notifications" => self.program_notifications = boolean(item)?,
            "clipboard-write" => {
                self.clipboard_write = choice(
                    item,
                    &[
                        ("allow", ClipboardWrite::Allow),
                        ("deny", ClipboardWrite::Deny),
                    ],
                )?;
            }
            "clipboard-read" => {
                self.clipboard_read = choice(
                    item,
                    &[
                        ("ask", ClipboardRead::Ask),
                        ("allow", ClipboardRead::Allow),
                        ("deny", ClipboardRead::Deny),
                    ],
                )?;
            }
            "shell-integration" => {
                self.shell_integration = choice(
                    item,
                    &[
                        ("auto", ShellIntegration::Auto),
                        ("none", ShellIntegration::Disabled),
                    ],
                )?;
            }
            "keybind-preset" => self.keybind_preset = keybind_preset(item)?,
            "scrollbar" => {
                self.scrollbar = choice(
                    item,
                    &[
                        ("system", ScrollbarVisibility::System),
                        ("never", ScrollbarVisibility::Never),
                    ],
                )?;
            }
            "default-profile" => {
                self.default_profile = match item.as_str() {
                    Some("") => None,
                    _ => Some(text(item, "a profile name")?.to_owned()),
                };
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn keybind_preset(item: &Item) -> Result<KeybindPreset, String> {
    choice(
        item,
        &[
            ("natural-text-editing", KeybindPreset::NaturalTextEditing),
            ("terminal-app", KeybindPreset::TerminalApp),
            ("none", KeybindPreset::Disabled),
        ],
    )
}

/// The keys that do something in the app, the same in every profile, given the top-level
/// `[keybind]` section. Read ahead of the rest: a profile's `"none"` needs them wherever that
/// section is in the file. (Its problems are reported when it's read in its turn.)
fn app_keys(text: &str, section: Option<&Item>) -> HashSet<Chord> {
    let mut keybinds = Keybinds::new();
    if let Some(item) = section {
        parse_keybinds(text, item, 0, None, &mut keybinds, &mut Vec::new());
    }
    keys::resolve(KeybindPreset::Disabled, &keybinds, None, &[])
        .into_iter()
        .filter(|(_, bound)| matches!(bound, Bound::Action(_)))
        .map(|(chord, _)| chord)
        .collect()
}

/// Reads a `[keybind]` section into `keybinds`; for a profile's, `app_keys` are the keys it
/// can't unbind. An entry with a problem is reported and left out.
fn parse_keybinds(
    text: &str,
    item: &Item,
    key_start: usize,
    app_keys: Option<&HashSet<Chord>>,
    keybinds: &mut Keybinds,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut report = |start, severity, message| {
        report_at(text, diagnostics, start, severity, message);
    };
    let Some(entries) = item.as_table_like() else {
        report(
            key_start,
            Severity::Error,
            "`keybind` is a section, like [keybind] followed by \"cmd+k\" = \"find\"".to_owned(),
        );
        return;
    };
    for (name, value) in entries.iter() {
        let start = entries
            .get_key_value(name)
            .and_then(|(key, _)| key.span())
            .map_or(key_start, |span| span.start);
        let value_start = value.span().map_or(start, |span| span.start);
        let shown = name.escape_debug();
        let Some(chord) = Chord::parse(name) else {
            report(
                start,
                Severity::Error,
                format!(
                    "`{shown}` isn't a key: write modifiers (cmd, ctrl, alt, shift) and one \
                     key, like \"cmd+shift+k\" (ignored)"
                ),
            );
            continue;
        };
        let bound = match binding(value) {
            Ok(bound) => bound,
            Err(problem) => {
                report(
                    value_start,
                    Severity::Error,
                    format!("`{shown}`: {problem}, found {}", describe(value)),
                );
                continue;
            }
        };
        if app_keys.is_some() && matches!(bound, Some(Bound::Action(_))) {
            report(
                value_start,
                Severity::Warning,
                format!(
                    "`{shown}`: profiles can only send text or use \"none\"; app actions go in \
                     the top-level [keybind] (ignored)"
                ),
            );
        } else if bound.is_none() && app_keys.is_some_and(|keys| keys.contains(&chord)) {
            report(
                value_start,
                Severity::Warning,
                format!(
                    "`{shown}` is an app shortcut, the same in every profile: unbind it in the \
                     top-level [keybind] (ignored)"
                ),
            );
        } else if keybinds.iter().any(|(other, _)| *other == chord) {
            report(
                start,
                Severity::Warning,
                format!("`{shown}` is the same key as an earlier line (ignored)"),
            );
        } else {
            if let Some(instead) = keys::without_shifted_symbol(chord) {
                report(
                    start,
                    Severity::Warning,
                    format!(
                        "`{shown}` is typed with Shift on a US keyboard, so it doesn't match \
                         there: write `{instead}`"
                    ),
                );
            }
            keybinds.push((chord, bound));
        }
    }
}

/// An action's name, `{ text = "…" }`, or `"none"` (`None`).
fn binding(item: &Item) -> Result<Option<Bound>, String> {
    if let Some(name) = item.as_str() {
        if name == "none" {
            return Ok(None);
        }
        return ACTIONS
            .iter()
            .find(|action| **action == name)
            .map(|&action| Some(Bound::Action(action)))
            .ok_or_else(|| {
                "expected an action's name (see Conch's README) or \"none\"".to_owned()
            });
    }
    item.as_table_like()
        .filter(|table| table.len() == 1)
        .and_then(|table| table.get("text"))
        .and_then(Item::as_str)
        .filter(|text| !text.is_empty())
        .map(|text| Some(Bound::Text(text.to_owned())))
        .ok_or_else(|| "expected an action's name, { text = \"…\" } or \"none\"".to_owned())
}

/// A non-empty string without control characters.
fn text<'a>(item: &'a Item, what: &str) -> Result<&'a str, String> {
    match item.as_str().map(str::trim) {
        Some(value) if value.chars().any(char::is_control) => {
            Err(format!("expected {what} without control characters"))
        }
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(format!("expected {what} in quotes")),
    }
}

/// A number (integer or decimal) in `min..=max`.
fn number(item: &Item, min: f64, max: f64) -> Result<f64, String> {
    let expected = || format!("expected a number from {min} to {max}");
    #[allow(clippy::cast_precision_loss, reason = "config numbers are small")]
    let value = match item.as_value() {
        Some(Value::Integer(n)) => *n.value() as f64,
        Some(Value::Float(n)) => *n.value(),
        _ => return Err(expected()),
    };
    if value.is_finite() && (min..=max).contains(&value) {
        // `+ 0.0` turns -0 into 0.
        Ok(value + 0.0)
    } else {
        Err(expected())
    }
}

/// A whole number in `min..=max`, converted to the option's type.
fn integer<T: TryFrom<i64>>(item: &Item, min: i64, max: i64) -> Result<T, String> {
    item.as_integer()
        .filter(|n| (min..=max).contains(n))
        .and_then(|n| T::try_from(n).ok())
        .ok_or_else(|| format!("expected a whole number from {min} to {max}"))
}

fn boolean(item: &Item) -> Result<bool, String> {
    item.as_bool()
        .ok_or_else(|| "expected true or false".to_owned())
}

/// One of a fixed set of names.
fn choice<T: Copy>(item: &Item, choices: &[(&str, T)]) -> Result<T, String> {
    let name = item.as_str().map(str::trim);
    choices
        .iter()
        .find(|(choice, _)| Some(*choice) == name)
        .map(|&(_, value)| value)
        .ok_or_else(|| {
            let names: Vec<String> = choices.iter().map(|(n, _)| format!("\"{n}\"")).collect();
            format!("expected one of {}", names.join(", "))
        })
}

/// `"Name"`, or `"light:A,dark:B"` (either order, spaces around the parts allowed).
fn theme(value: &str) -> Result<Theme, String> {
    if !value.contains(':') {
        return Ok(Theme::Single(value.to_owned()));
    }
    let (mut light, mut dark) = (None, None);
    for part in value.split(',') {
        let (side, name) = part.split_once(':').unwrap_or((part, ""));
        let name = name.trim();
        let slot = match side.trim() {
            "light" => &mut light,
            "dark" => &mut dark,
            _ => return Err(theme_pair_error()),
        };
        if name.is_empty() || slot.is_some() {
            return Err(theme_pair_error());
        }
        *slot = Some(name.to_owned());
    }
    match (light, dark) {
        (Some(light), Some(dark)) => Ok(Theme::Pair { light, dark }),
        _ => Err(theme_pair_error()),
    }
}

fn theme_pair_error() -> String {
    "expected a theme name, or \"light:<name>,dark:<name>\"".to_owned()
}

/// Reads the `[profile.<name>]` sections into `profiles`, reporting problems in `diagnostics`.
/// A profile with problems keeps the settings that were fine.
fn parse_profiles(
    text: &str,
    item: &Item,
    key_start: usize,
    app_keys: &HashSet<Chord>,
    profiles: &mut Vec<Profile>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(sections) = item.as_table_like() else {
        report_at(
            text,
            diagnostics,
            key_start,
            Severity::Error,
            "`profile` is for sections like [profile.work]".to_owned(),
        );
        return;
    };
    for (name, section) in sections.iter() {
        let section_start = sections
            .get_key_value(name)
            .and_then(|(key, _)| key.span())
            .map_or(key_start, |span| span.start);
        let bad_name = name.is_empty() || name.chars().any(char::is_control) || name.trim() != name;
        if bad_name {
            report_at(
                text,
                diagnostics,
                section_start,
                Severity::Error,
                format!(
                    "profile name \"{}\" can't be used: names need some text, without control \
                     characters or spaces at either end (ignored)",
                    name.escape_debug()
                ),
            );
            continue;
        }
        let Some(options) = section.as_table_like() else {
            report_at(
                text,
                diagnostics,
                section_start,
                Severity::Error,
                format!("`profile.{}` must be a section", name.escape_debug()),
            );
            continue;
        };
        let mut profile = Profile {
            name: name.to_owned(),
            ..Profile::default()
        };
        for (key, value) in options.iter() {
            let start = options
                .get_key_value(key)
                .and_then(|(k, _)| k.span())
                .map_or(section_start, |span| span.start);
            if key == "keybind" {
                parse_keybinds(
                    text,
                    value,
                    start,
                    Some(app_keys),
                    &mut profile.keybinds,
                    diagnostics,
                );
                continue;
            }
            let mut report = |start, severity, message| {
                report_at(text, diagnostics, start, severity, message);
            };
            match set_profile_option(&mut profile, key, value) {
                Ok(true) => {}
                Ok(false) => report(
                    start,
                    Severity::Warning,
                    format!(
                        "unknown profile option `{}` (ignored; profiles can set font-family, \
                         font-size, theme, command, working-directory, env, keybind-preset and \
                         keybind)",
                        key.escape_debug()
                    ),
                ),
                Err(problem) => report(
                    value.span().map_or(start, |span| span.start),
                    Severity::Error,
                    format!("`{key}`: {problem}, found {}", describe(value)),
                ),
            }
        }
        profiles.push(profile);
    }
}

/// Adds a diagnostic about the byte offset `start` of the file.
fn report_at(
    text: &str,
    diagnostics: &mut Vec<Diagnostic>,
    start: usize,
    severity: Severity,
    message: String,
) {
    let (line, column) = line_column(text, start);
    diagnostics.push(Diagnostic {
        line,
        column,
        severity,
        message,
    });
}

/// Sets one profile option: `Ok(false)` if there's no such option, the reason if the value is
/// invalid.
fn set_profile_option(profile: &mut Profile, key: &str, item: &Item) -> Result<bool, String> {
    match key {
        "font-family" => profile.font_family = Some(text(item, "a font family name")?.to_owned()),
        "font-size" => profile.font_size = Some(number(item, 4.0, 200.0)?),
        "theme" => profile.theme = Some(theme(text(item, "a theme name")?)?),
        "command" => profile.command = Some(command(item)?),
        "working-directory" => {
            let folder = text(item, "a folder")?;
            let home_relative = folder == "~" || folder.starts_with("~/");
            if !(folder.starts_with('/') || home_relative) {
                return Err("expected a full path like \"/Users/me/src\" or \"~/src\"".to_owned());
            }
            profile.working_directory = Some(folder.to_owned());
        }
        "env" => profile.env = env(item)?,
        "keybind-preset" => profile.keybind_preset = Some(keybind_preset(item)?),
        _ => return Ok(false),
    }
    Ok(true)
}

/// A program and its arguments: `"fish"` or `["fish", "-l"]`.
fn command(item: &Item) -> Result<Vec<String>, String> {
    let expected = || "expected a program in quotes, or a list like [\"fish\", \"-l\"]".to_owned();
    if item.as_str().is_some() {
        return text(item, "a program")
            .map(|program| vec![program.to_owned()])
            .map_err(|_| expected());
    }
    let list = item.as_array().ok_or_else(expected)?;
    let words: Option<Vec<String>> = list
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|word| !word.chars().any(char::is_control))
                .map(str::to_owned)
        })
        .collect();
    match words {
        Some(words)
            if words
                .first()
                .is_some_and(|program| !program.trim().is_empty()) =>
        {
            Ok(words)
        }
        _ => Err(expected()),
    }
}

/// Environment variables: `{ NAME = "value", ... }`.
fn env(item: &Item) -> Result<Vec<(String, String)>, String> {
    let expected = || "expected variables like { EDITOR = \"vim\" }".to_owned();
    let table = item.as_table_like().ok_or_else(expected)?;
    table
        .iter()
        .map(|(name, value)| {
            let valid_name = !name.is_empty() && !name.contains(['=', '\0']);
            match value.as_str() {
                Some(value) if valid_name && !value.contains('\0') => {
                    Ok((name.to_owned(), value.to_owned()))
                }
                _ => Err(expected()),
            }
        })
        .collect()
}

/// What a value is, for messages.
fn describe(item: &Item) -> String {
    match item {
        // Debug formatting quotes strings and escapes line breaks, and shows `10.0` as such.
        Item::Value(Value::String(s)) => format!("{:?}", s.value()),
        Item::Value(Value::Integer(n)) => n.value().to_string(),
        Item::Value(Value::Float(n)) => format!("{:?}", n.value()),
        Item::Value(Value::Boolean(b)) => b.value().to_string(),
        Item::Value(Value::Datetime(_)) => "a date".to_owned(),
        Item::Value(Value::Array(_)) | Item::ArrayOfTables(_) => "a list".to_owned(),
        Item::Value(Value::InlineTable(_)) | Item::Table(_) => "a table".to_owned(),
        Item::None => "nothing".to_owned(),
    }
}

/// The 1-based line and column (in characters) of a byte offset.
fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let before = text.get(..offset.min(text.len())).unwrap_or(text);
    // A byte-order mark at the start isn't a column.
    let before = before.strip_prefix('\u{feff}').unwrap_or(before);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, column)
}

/// Where the config file lives: `$XDG_CONFIG_HOME/conch/config.toml` if that variable is an
/// absolute path (as the XDG spec requires), else `~/.config/conch/config.toml`. `None` without
/// a usable `HOME`.
pub fn config_path(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Option<PathBuf> {
    let (mut home, mut xdg) = (None, None);
    for (name, value) in vars {
        match name.to_str() {
            Some("HOME") => home = Some(PathBuf::from(value)),
            Some("XDG_CONFIG_HOME") => xdg = Some(PathBuf::from(value)),
            _ => {}
        }
    }
    let base = match (xdg, home) {
        (Some(xdg), _) if xdg.is_absolute() => xdg,
        (_, Some(home)) if home.is_absolute() => home.join(".config"),
        _ => return None,
    };
    Some(base.join("conch").join("config.toml"))
}

/// Reads the config file (for reloading: it never creates one). A missing file is an error of kind
/// `NotFound`; errors name the file.
///
/// # Errors
///
/// If the file is missing, can't be read (permissions, a folder, not UTF-8) or is a broken
/// symbolic link.
pub fn load(path: &Path) -> io::Result<Loaded> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Config::parse(&text)),
        Err(err) => {
            let message = if is_broken_link(path, &err) {
                format!("{} is a broken symbolic link", path.display())
            } else {
                format!("{}: {err}", path.display())
            };
            Err(io::Error::new(err.kind(), message))
        }
    }
}

/// Reads the config file, or on first launch (no file yet) writes [`DEFAULT_FILE`] there and
/// returns the defaults. An existing file is never rewritten. If the file can't be created (a
/// read-only folder), the defaults come back with a warning.
///
/// # Errors
///
/// If the file exists but can't be read (see [`load`]).
pub fn load_or_create(path: &Path) -> io::Result<Loaded> {
    match load(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound && !is_link(path) => Ok(create(path)),
        other => other,
    }
}

/// Writes the default file; the defaults (with a warning if it couldn't be written).
fn create(path: &Path) -> Loaded {
    let mut loaded = Config::parse(DEFAULT_FILE);
    let problem = match write_new(path) {
        Ok(()) => return loaded,
        // Something is there already: another process's new file counts; otherwise (a broken
        // link in the way, say) say why there's no file.
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => match load(path) {
            Ok(theirs) => return theirs,
            Err(err) => err.to_string(),
        },
        Err(err) => format!("{}: {err}", path.display()),
    };
    loaded.diagnostics.push(Diagnostic {
        line: 0,
        column: 0,
        severity: Severity::Warning,
        message: format!("couldn't create the config file ({problem}); using the defaults"),
    });
    loaded
}

/// Writes [`DEFAULT_FILE`] at `path` unless something is there already. It's written to a
/// temporary file first and hard-linked into place, so a failed write never leaves a partial
/// config behind and an existing file is never replaced.
fn write_new(path: &Path) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".new-{}", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .and_then(|mut file| file.write_all(DEFAULT_FILE.as_bytes()));
    let linked = written.and_then(|()| fs::hard_link(&temporary, path));
    let _ = fs::remove_file(&temporary);
    linked
}

fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// A symbolic link whose target is missing reads as "not found".
fn is_broken_link(path: &Path, err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::NotFound && is_link(path)
}
