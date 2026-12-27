//! Keyboard shortcuts: the key syntax (`cmd+shift+k`), the actions, the built-in presets and
//! defaults, and what each layer of the config does to them.

use std::collections::HashSet;

/// ⌘, as a bit of [`Chord::modifiers`].
pub const CMD: u8 = 1;
/// ⌃, as a bit of [`Chord::modifiers`].
pub const CTRL: u8 = 2;
/// ⌥ (`alt`, `opt` or `option`), as a bit of [`Chord::modifiers`].
pub const ALT: u8 = 4;
/// ⇧, as a bit of [`Chord::modifiers`].
pub const SHIFT: u8 = 8;

/// A key with its modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    /// [`CMD`], [`CTRL`], [`ALT`] and [`SHIFT`] bits.
    pub modifiers: u8,
    /// The key.
    pub key: Key,
}

/// The key of a [`Chord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A named key (arrows, Return, F1…), by its macOS virtual key code: these are the same on
    /// every keyboard layout.
    Code(u16),
    /// The character a key types without modifiers, in lower case: it follows the layout, as
    /// menu shortcuts do.
    Char(char),
}

/// The named keys and their macOS virtual key codes (`kVK_…`).
const NAMED_KEYS: &[(&str, u16)] = &[
    ("left", 123),
    ("right", 124),
    ("down", 125),
    ("up", 126),
    ("home", 115),
    ("end", 119),
    ("pageup", 116),
    ("pagedown", 121),
    ("backspace", 51),
    ("delete", 117),
    ("return", 36),
    ("tab", 48),
    ("escape", 53),
    ("space", 49),
    ("f1", 122),
    ("f2", 120),
    ("f3", 99),
    ("f4", 118),
    ("f5", 96),
    ("f6", 97),
    ("f7", 98),
    ("f8", 100),
    ("f9", 101),
    ("f10", 109),
    ("f11", 103),
    ("f12", 111),
    ("f13", 105),
    ("f14", 107),
    ("f15", 113),
    ("f16", 106),
    ("f17", 64),
    ("f18", 79),
    ("f19", 80),
    ("f20", 90),
];

impl Chord {
    /// A key as the config writes it, such as `cmd+shift+k` or `alt+left`; `None` if it isn't
    /// one. Modifiers come first, in any order and any case.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.to_lowercase();
        // `+` is both the separator and a key.
        let (modifier_names, key) = match text.strip_suffix('+') {
            Some("") => ("", "+"),
            Some(rest) => (rest.strip_suffix('+')?, "+"),
            None => text.rsplit_once('+').unwrap_or(("", &text)),
        };
        let mut modifiers = 0;
        for name in modifier_names
            .split('+')
            .filter(|_| !modifier_names.is_empty())
        {
            let bit = match name {
                "cmd" => CMD,
                "ctrl" => CTRL,
                "alt" | "opt" | "option" => ALT,
                "shift" => SHIFT,
                _ => return None,
            };
            if modifiers & bit != 0 {
                return None;
            }
            modifiers |= bit;
        }
        let key = if let Some(&(_, code)) = NAMED_KEYS.iter().find(|(name, _)| *name == key) {
            Key::Code(code)
        } else {
            let mut chars = key.chars();
            let c = chars.next()?;
            if chars.next().is_some() || c.is_whitespace() || c.is_control() {
                return None;
            }
            Key::Char(c)
        };
        Some(Self { modifiers, key })
    }
}

/// What a key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    /// One of [`ACTIONS`].
    Action(&'static str),
    /// Sends these characters to the program.
    Text(String),
}

/// The actions a key can be bound to.
pub const ACTIONS: &[&str] = &[
    "new-window",
    "new-tab",
    "close",
    "close-window",
    "toggle-full-screen",
    "previous-tab",
    "next-tab",
    "select-tab-1",
    "select-tab-2",
    "select-tab-3",
    "select-tab-4",
    "select-tab-5",
    "select-tab-6",
    "select-tab-7",
    "select-tab-8",
    "select-last-tab",
    "split-right",
    "split-down",
    "select-pane-left",
    "select-pane-right",
    "select-pane-up",
    "select-pane-down",
    "previous-pane",
    "next-pane",
    "zoom-pane",
    "copy",
    "paste",
    "select-all",
    "find",
    "find-next",
    "find-previous",
    "use-selection-for-find",
    "font-bigger",
    "font-smaller",
    "font-reset",
    "previous-command",
    "next-command",
    "select-output",
    "copy-output",
    "copy-command",
    "scroll-line-up",
    "scroll-line-down",
    "scroll-page-up",
    "scroll-page-down",
    "scroll-to-top",
    "scroll-to-bottom",
    "clear-buffer",
    "clear-scrollback",
    "open-config",
    "reload-config",
];

/// The shortcuts without any setting. Where an action has several, menus show the first.
const DEFAULTS: &[(&str, &str)] = &[
    ("cmd+n", "new-window"),
    ("cmd+t", "new-tab"),
    ("cmd+w", "close"),
    ("cmd+f", "find"),
    ("cmd+g", "find-next"),
    ("cmd+shift+g", "find-previous"),
    ("cmd+d", "split-right"),
    ("cmd+shift+d", "split-down"),
    ("cmd+alt+left", "select-pane-left"),
    ("cmd+alt+right", "select-pane-right"),
    ("cmd+alt+up", "select-pane-up"),
    ("cmd+alt+down", "select-pane-down"),
    ("cmd+shift+return", "zoom-pane"),
    ("cmd+shift+[", "previous-tab"),
    ("cmd+shift+]", "next-tab"),
    ("cmd+1", "select-tab-1"),
    ("cmd+2", "select-tab-2"),
    ("cmd+3", "select-tab-3"),
    ("cmd+4", "select-tab-4"),
    ("cmd+5", "select-tab-5"),
    ("cmd+6", "select-tab-6"),
    ("cmd+7", "select-tab-7"),
    ("cmd+8", "select-tab-8"),
    ("cmd+9", "select-last-tab"),
    // ⌘+ (the keypad's too), ⌘=, and ⌘+ typed with Shift on the `=` key: to the person one key,
    // so a setting for any of them replaces all three (see `resolve`).
    ("cmd++", "font-bigger"),
    ("cmd+=", "font-bigger"),
    ("cmd+shift+=", "font-bigger"),
    ("cmd+-", "font-smaller"),
    ("cmd+0", "font-reset"),
    ("cmd+,", "open-config"),
    ("cmd+shift+,", "reload-config"),
    ("cmd+up", "previous-command"),
    ("cmd+down", "next-command"),
    // iTerm2's keys for the same: menus show the ones above.
    ("cmd+shift+up", "previous-command"),
    ("cmd+shift+down", "next-command"),
    ("cmd+shift+a", "select-output"),
    ("cmd+c", "copy"),
    ("cmd+v", "paste"),
    ("cmd+a", "select-all"),
    ("cmd+k", "clear-buffer"),
    ("cmd+return", "toggle-full-screen"),
    ("cmd+[", "previous-pane"),
    ("cmd+]", "next-pane"),
    ("cmd+shift+w", "close-window"),
    ("cmd+home", "scroll-to-top"),
    ("cmd+end", "scroll-to-bottom"),
    ("cmd+pageup", "scroll-page-up"),
    ("cmd+pagedown", "scroll-page-down"),
    ("shift+pageup", "scroll-page-up"),
    ("shift+pagedown", "scroll-page-down"),
    ("cmd+e", "use-selection-for-find"),
];

/// The symbols a US keyboard types with Shift, each with the key it's on. `+` isn't here: it
/// stands for the key that types it.
const SHIFTED_SYMBOLS: &[(char, char)] = &[
    ('~', '`'),
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
];

/// For a chord written with a symbol that takes Shift on a US keyboard (`cmd+{`), which a key
/// press there never matches: how to write it instead (`cmd+shift+[`).
pub(crate) fn without_shifted_symbol(chord: Chord) -> Option<String> {
    let Key::Char(symbol) = chord.key else {
        return None;
    };
    let &(_, key) = SHIFTED_SYMBOLS.iter().find(|(c, _)| *c == symbol)?;
    let modifiers: String = [(CMD, "cmd+"), (CTRL, "ctrl+"), (ALT, "alt+")]
        .iter()
        .filter(|(bit, _)| chord.modifiers & bit != 0)
        .map(|&(_, name)| name)
        .collect();
    Some(format!("{modifiers}shift+{key}"))
}

/// iTerm2's "Natural Text Editing" keys, without its ⌦ → ^D (on an empty line that closes the
/// shell).
const NATURAL_TEXT_EDITING: &[(&str, &str)] = &[
    ("alt+left", "\u{1b}b"),
    ("alt+right", "\u{1b}f"),
    ("cmd+left", "\u{1}"),
    ("cmd+right", "\u{5}"),
    ("alt+backspace", "\u{1b}\u{7f}"),
    ("cmd+backspace", "\u{15}"),
    ("alt+delete", "\u{1b}d"),
];

/// iTerm2's "Terminal.app Compatibility" keys that send text.
const TERMINAL_APP: &[(&str, &str)] = &[
    ("shift+up", "\u{1b}[A"),
    ("ctrl+up", "\u{1b}[A"),
    ("ctrl+shift+up", "\u{1b}[A"),
    ("alt+up", "\u{1b}\u{1b}[A"),
    ("shift+down", "\u{1b}[B"),
    ("ctrl+down", "\u{1b}[B"),
    ("ctrl+shift+down", "\u{1b}[B"),
    ("alt+down", "\u{1b}\u{1b}[B"),
    ("ctrl+left", "\u{1b}[1;5D"),
    ("ctrl+shift+left", "\u{1b}[D"),
    ("alt+left", "\u{1b}b"),
    ("ctrl+right", "\u{1b}[1;5C"),
    ("ctrl+shift+right", "\u{1b}[C"),
    ("alt+right", "\u{1b}f"),
    ("shift+f5", "\u{1b}[25~"),
    ("shift+f6", "\u{1b}[26~"),
    ("shift+f7", "\u{1b}[28~"),
    ("shift+f8", "\u{1b}[29~"),
    ("shift+home", "\u{1b}[H"),
    ("shift+end", "\u{1b}[F"),
    // ⌃^, written as the key types without Shift.
    ("ctrl+shift+6", "\u{1e}"),
];

/// The same preset's keys that act in the app instead.
const TERMINAL_APP_ACTIONS: &[(&str, &str)] = &[
    ("ctrl+home", "scroll-to-top"),
    ("ctrl+end", "scroll-to-bottom"),
];

/// `keybind-preset`: a built-in set of keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeybindPreset {
    /// `"natural-text-editing"`.
    NaturalTextEditing,
    /// `"terminal-app"`.
    TerminalApp,
    /// `"none"`.
    Disabled,
}

impl KeybindPreset {
    fn keys(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::NaturalTextEditing => NATURAL_TEXT_EDITING,
            Self::TerminalApp => TERMINAL_APP,
            Self::Disabled => &[],
        }
    }

    fn actions(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::TerminalApp => TERMINAL_APP_ACTIONS,
            Self::NaturalTextEditing | Self::Disabled => &[],
        }
    }
}

/// A `[keybind]` section's keys, in the file's order; `None` for `"none"`.
pub type Keybinds = Vec<(Chord, Option<Bound>)>;

/// The keys in effect, from the highest layer down: the profile's `keybind` and preset, the
/// global `[keybind]` and preset, then the defaults. A profile's preset takes the global
/// preset's place (so `"none"` turns it off). The highest layer that names a key decides it, so
/// the result has each key once, an action's most specific key first.
pub(crate) fn resolve(
    preset: KeybindPreset,
    keybinds: &Keybinds,
    profile_preset: Option<KeybindPreset>,
    profile_keybinds: &[(Chord, Option<Bound>)],
) -> Vec<(Chord, Bound)> {
    let text = |preset: KeybindPreset| {
        preset.keys().iter().filter_map(|&(key, text)| {
            Some((Chord::parse(key)?, Some(Bound::Text(text.to_owned()))))
        })
    };
    let global_preset = if profile_preset.is_some() {
        KeybindPreset::Disabled
    } else {
        preset
    };
    let settings: Keybinds = profile_keybinds
        .iter()
        .cloned()
        .chain(text(profile_preset.unwrap_or(KeybindPreset::Disabled)))
        .chain(keybinds.iter().cloned())
        .chain(text(global_preset))
        .collect();
    let defaults = || {
        DEFAULTS
            .iter()
            .filter_map(|&(key, action)| Some((Chord::parse(key)?, action)))
    };
    let bigger_is_set = defaults().any(|(chord, action)| {
        action == "font-bigger" && settings.iter().any(|(set, _)| *set == chord)
    });
    let defaults = defaults()
        .filter(|&(_, action)| !(bigger_is_set && action == "font-bigger"))
        .map(|(chord, action)| (chord, Some(Bound::Action(action))));
    // After the defaults (they share no key), so menus keep showing the default's.
    let preset_actions = profile_preset
        .unwrap_or(preset)
        .actions()
        .iter()
        .filter_map(|&(key, action)| Some((Chord::parse(key)?, Some(Bound::Action(action)))));
    let mut decided = HashSet::new();
    settings
        .into_iter()
        .chain(defaults)
        .chain(preset_actions)
        .filter(|(chord, _)| decided.insert(*chord))
        .filter_map(|(chord, bound)| Some((chord, bound?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_tables_are_well_formed() {
        for table in [
            DEFAULTS,
            NATURAL_TEXT_EDITING,
            TERMINAL_APP,
            TERMINAL_APP_ACTIONS,
        ] {
            let mut seen = HashSet::new();
            for (key, _) in table {
                let chord = Chord::parse(key);
                assert!(chord.is_some_and(|chord| seen.insert(chord)), "{key}");
            }
        }
        for (key, action) in DEFAULTS.iter().chain(TERMINAL_APP_ACTIONS) {
            assert!(ACTIONS.contains(action), "{key}: {action}");
        }
    }
}
