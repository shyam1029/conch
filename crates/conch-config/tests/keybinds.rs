//! `keybind-preset` and `[keybind]`: the key syntax, diagnostics, presets and precedence.

use conch_config::keys::{ALT, Bound, CMD, CTRL, Chord, Key, SHIFT};
use conch_config::{Config, Loaded, Severity};

fn parse(text: &str) -> Loaded {
    Config::parse(text)
}

fn chord(text: &str) -> Chord {
    Chord::parse(text).unwrap_or_else(|| panic!("{text} is a key"))
}

/// What `key` does for terminals of `profile` ("" for the top level).
fn bound(config: &Config, profile: &str, key: &str) -> Option<Bound> {
    let chord = chord(key);
    config
        .key_bindings(profile)
        .into_iter()
        .find(|(c, _)| *c == chord)
        .map(|(_, bound)| bound)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "compared with what `bound` returns"
)]
fn action(name: &'static str) -> Option<Bound> {
    Some(Bound::Action(name))
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "compared with what `bound` returns"
)]
fn send(text: &str) -> Option<Bound> {
    Some(Bound::Text(text.to_owned()))
}

#[test]
fn the_key_syntax() {
    let k = chord("cmd+k");
    assert_eq!((k.modifiers, k.key), (CMD, Key::Char('k')));
    assert_eq!(chord("Shift+CMD+K"), chord("cmd+shift+k"));
    for alt in ["alt+x", "opt+x", "option+x"] {
        assert_eq!(chord(alt).modifiers, ALT, "{alt}");
    }
    assert_eq!(
        chord("ctrl+alt+shift+cmd+x").modifiers,
        CTRL | ALT | SHIFT | CMD
    );
    assert_eq!(chord("cmd++").key, Key::Char('+'));
    assert_eq!(chord("+").key, Key::Char('+'));
    // Named keys are macOS virtual key codes.
    for (name, code) in [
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
        ("f12", 111),
        ("f20", 90),
    ] {
        assert_eq!(chord(name).key, Key::Code(code), "{name}");
    }
    for bad in [
        "",
        "cmd",
        "cmd+",
        "cmd+cmd+k",
        "super+k",
        "k+cmd",
        "cmd+kk",
        "f21",
        "cmd+ ",
    ] {
        assert_eq!(Chord::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn the_defaults_are_todays_shortcuts_and_natural_text_editing() {
    let config = Config::default();
    for (key, name) in [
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
        ("cmd+8", "select-tab-8"),
        ("cmd+9", "select-last-tab"),
        ("cmd++", "font-bigger"),
        ("cmd+=", "font-bigger"),
        ("cmd+shift+=", "font-bigger"),
        ("cmd+-", "font-smaller"),
        ("cmd+0", "font-reset"),
        ("cmd+,", "open-config"),
        ("cmd+shift+,", "reload-config"),
        ("cmd+up", "previous-command"),
        ("cmd+down", "next-command"),
        ("cmd+shift+a", "select-output"),
        ("cmd+c", "copy"),
        ("cmd+v", "paste"),
        ("cmd+a", "select-all"),
    ] {
        assert_eq!(bound(&config, "", key), action(name), "{key}");
    }
    for (key, text) in [
        ("alt+left", "\u{1b}b"),
        ("alt+right", "\u{1b}f"),
        ("cmd+left", "\u{1}"),
        ("cmd+right", "\u{5}"),
        ("alt+backspace", "\u{1b}\u{7f}"),
        ("cmd+backspace", "\u{15}"),
        ("alt+delete", "\u{1b}d"),
    ] {
        assert_eq!(bound(&config, "", key), send(text), "{key}");
    }
    // Forward delete stays the terminal's own: ^D on an empty line would close the shell.
    assert_eq!(bound(&config, "", "delete"), None);
    // Control keys are the program's, unless the person binds them.
    assert_eq!(bound(&config, "", "ctrl+tab"), None);
    assert_eq!(bound(&config, "", "ctrl+shift+tab"), None);
}

#[test]
fn a_preset_can_be_chosen() {
    let none = parse("keybind-preset = \"none\"\n");
    assert!(none.diagnostics.is_empty(), "{:?}", none.diagnostics);
    assert_eq!(bound(&none.config, "", "alt+left"), None);
    assert_eq!(
        bound(&none.config, "", "cmd+t"),
        action("new-tab"),
        "the defaults stay"
    );

    let terminal = parse("keybind-preset = \"terminal-app\"\n");
    assert!(
        terminal.diagnostics.is_empty(),
        "{:?}",
        terminal.diagnostics
    );
    for (key, text) in [
        ("alt+left", "\u{1b}b"),
        ("alt+right", "\u{1b}f"),
        ("shift+up", "\u{1b}[A"),
        ("ctrl+down", "\u{1b}[B"),
        ("ctrl+shift+up", "\u{1b}[A"),
        ("alt+up", "\u{1b}\u{1b}[A"),
        ("ctrl+left", "\u{1b}[1;5D"),
        ("ctrl+shift+right", "\u{1b}[C"),
        ("shift+f5", "\u{1b}[25~"),
        ("shift+f8", "\u{1b}[29~"),
        ("shift+home", "\u{1b}[H"),
        ("shift+end", "\u{1b}[F"),
        ("ctrl+shift+6", "\u{1e}"),
    ] {
        assert_eq!(bound(&terminal.config, "", key), send(text), "{key}");
    }
    assert_eq!(bound(&terminal.config, "", "cmd+left"), None);

    let bad = parse("keybind-preset = \"vim\"\n");
    assert!(bad.has_errors(), "{:?}", bad.diagnostics);
}

#[test]
fn keybind_sets_unbinds_and_sends_text() {
    let loaded = parse(
        "[keybind]\n\"cmd+shift+t\" = \"new-tab\"\n\"cmd+t\" = \"none\"\n\
         \"alt+left\" = { text = \"\\u001b[1;3D\" }\n",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let config = loaded.config;
    assert_eq!(bound(&config, "", "cmd+shift+t"), action("new-tab"));
    assert_eq!(bound(&config, "", "cmd+t"), None);
    assert_eq!(bound(&config, "", "alt+left"), send("\u{1b}[1;3D"));
    // What a menu shows: the person's key comes before the defaults.
    let first = config
        .key_bindings("")
        .into_iter()
        .find(|(_, bound)| *bound == Bound::Action("new-tab"));
    assert_eq!(first.map(|(c, _)| c), Some(chord("cmd+shift+t")));
    // The first default of an action is the one shown.
    let font = Config::default()
        .key_bindings("")
        .into_iter()
        .find(|(_, bound)| *bound == Bound::Action("font-bigger"));
    assert_eq!(font.map(|(c, _)| c), Some(chord("cmd++")));
}

#[test]
fn mistakes_are_reported_where_they_are_and_ignored() {
    let loaded = parse(concat!(
        "[keybind]\n",
        "\"super+k\" = \"new-tab\"\n",
        "\"cmd+k\" = \"clear-everything\"\n",
        "\"cmd+j\" = { txt = \"a\" }\n",
        "\"cmd+y\" = 3\n",
        "\"cmd+u\" = { text = \"\" }\n",
        "\"cmd+shift+i\" = \"new-tab\"\n",
        "\"shift+cmd+I\" = \"find\"\n",
    ));
    let at: Vec<(usize, usize, Severity)> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.line, d.column, d.severity))
        .collect();
    assert_eq!(
        at,
        [
            (2, 1, Severity::Error),
            (3, 11, Severity::Error),
            (4, 11, Severity::Error),
            (5, 11, Severity::Error),
            (6, 11, Severity::Error),
            (8, 1, Severity::Warning),
        ],
        "{:?}",
        loaded.diagnostics
    );
    assert!(loaded.diagnostics[0].message.contains("super+k"));
    assert!(loaded.diagnostics[1].message.contains("clear-everything"));
    assert_eq!(
        bound(&loaded.config, "", "cmd+k"),
        action("clear-buffer"),
        "the default stays"
    );
    assert_eq!(
        bound(&loaded.config, "", "cmd+shift+i"),
        action("new-tab"),
        "the first counts"
    );

    let not_a_table = parse("keybind = 3\n");
    assert!(not_a_table.has_errors(), "{:?}", not_a_table.diagnostics);
}

#[test]
fn a_profile_overrides_text_keys_only() {
    let loaded = parse(concat!(
        "[keybind]\n",
        "\"alt+left\" = { text = \"global\" }\n",
        "[profile.old]\n",
        "keybind-preset = \"none\"\n",
        "[profile.old.keybind]\n",
        "\"alt+up\" = { text = \"mine\" }\n",
        "\"cmd+t\" = \"find\"\n",
        "\"cmd+w\" = \"none\"\n",
        "\"alt+left\" = \"none\"\n",
        "[profile.apple]\n",
        "keybind-preset = \"terminal-app\"\n",
        "[profile.plain]\n",
        "font-size = 14\n",
    ));
    let warnings: Vec<(usize, Severity)> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.line, d.severity))
        .collect();
    assert_eq!(
        warnings,
        [(7, Severity::Warning), (8, Severity::Warning)],
        "{:?}",
        loaded.diagnostics
    );
    let config = loaded.config;
    assert_eq!(bound(&config, "old", "alt+up"), send("mine"));
    assert_eq!(bound(&config, "old", "cmd+t"), action("new-tab"), "ignored");
    assert_eq!(
        bound(&config, "old", "cmd+w"),
        action("close"),
        "app keys are global"
    );
    // Its preset takes the global preset's place; the global [keybind] still counts.
    assert_eq!(bound(&config, "old", "cmd+left"), None);
    // "none" removes a key that sends text.
    assert_eq!(bound(&config, "old", "alt+left"), None);
    // A profile's preset is above the global [keybind].
    assert_eq!(bound(&config, "apple", "alt+left"), send("\u{1b}b"));
    assert_eq!(bound(&config, "apple", "shift+up"), send("\u{1b}[A"));
    assert_eq!(bound(&config, "apple", "cmd+left"), None);
    // A profile without keys, and an unknown one, use the top level's.
    assert_eq!(bound(&config, "plain", "cmd+left"), send("\u{1}"));
    assert_eq!(bound(&config, "plain", "alt+left"), send("global"));
    assert_eq!(bound(&config, "nobody", "cmd+left"), send("\u{1}"));
}

#[test]
fn a_profile_cannot_unbind_an_app_key_wherever_it_was_bound() {
    // The profile comes before the [keybind] that binds the key.
    let loaded = parse(concat!(
        "[profile.a.keybind]\n",
        "\"cmd+j\" = \"none\"\n",
        "\"cmd+t\" = \"none\"\n",
        "[keybind]\n",
        "\"cmd+j\" = \"find\"\n",
        "\"cmd+t\" = { text = \"t\" }\n",
    ));
    let at: Vec<usize> = loaded.diagnostics.iter().map(|d| d.line).collect();
    assert_eq!(at, [2], "{:?}", loaded.diagnostics);
    assert_eq!(bound(&loaded.config, "a", "cmd+j"), action("find"));
    assert_eq!(bound(&loaded.config, "a", "cmd+t"), None, "it sends text");
}

#[test]
fn the_keys_for_bigger_text_are_one_key() {
    let keys = ["cmd++", "cmd+=", "cmd+shift+="];
    for name in keys {
        for value in ["none", "split-right"] {
            let loaded = parse(&format!("[keybind]\n\"{name}\" = \"{value}\"\n"));
            assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
            let table = loaded.config.key_bindings("");
            assert!(
                !table
                    .iter()
                    .any(|(_, bound)| *bound == Bound::Action("font-bigger")),
                "{name} = {value}"
            );
            for other in keys {
                let expected =
                    (other == name && value != "none").then_some(Bound::Action("split-right"));
                assert_eq!(
                    bound(&loaded.config, "", other),
                    expected,
                    "{name}: {other}"
                );
            }
        }
    }
    // What the menu shows for the person's key.
    let loaded = parse("[keybind]\n\"cmd++\" = \"split-right\"\n");
    let shown = loaded
        .config
        .key_bindings("")
        .into_iter()
        .find(|(_, bound)| *bound == Bound::Action("split-right"));
    assert_eq!(shown.map(|(c, _)| c), Some(chord("cmd++")));
}

#[test]
fn a_symbol_typed_with_shift_is_pointed_out() {
    let loaded = parse(concat!(
        "[keybind]\n",
        "\"cmd+{\" = \"find\"\n",
        "\"cmd+shift+!\" = \"find\"\n",
        "\"cmd++\" = \"find\"\n",
    ));
    let found: Vec<(usize, Severity)> = loaded
        .diagnostics
        .iter()
        .map(|d| (d.line, d.severity))
        .collect();
    assert_eq!(
        found,
        [(2, Severity::Warning), (3, Severity::Warning)],
        "{:?}",
        loaded.diagnostics
    );
    assert!(loaded.diagnostics[0].message.contains("cmd+shift+["));
    assert!(loaded.diagnostics[1].message.contains("cmd+shift+1"));
    // Kept: on some layouts (AZERTY's "!") the key types it without Shift.
    assert_eq!(bound(&loaded.config, "", "cmd+{"), action("find"));
}

#[test]
fn the_window_pane_scroll_clear_and_find_actions_have_their_defaults() {
    let config = parse("").config;
    for (key, name) in [
        ("cmd+k", "clear-buffer"),
        ("cmd+return", "toggle-full-screen"),
        ("cmd+[", "previous-pane"),
        ("cmd+]", "next-pane"),
        ("cmd+shift+w", "close-window"),
        ("cmd+e", "use-selection-for-find"),
        ("cmd+up", "previous-command"),
        ("cmd+shift+up", "previous-command"),
        ("cmd+down", "next-command"),
        ("cmd+shift+down", "next-command"),
        ("cmd+home", "scroll-to-top"),
        ("cmd+end", "scroll-to-bottom"),
        ("cmd+pageup", "scroll-page-up"),
        ("cmd+pagedown", "scroll-page-down"),
        ("shift+pageup", "scroll-page-up"),
        ("shift+pagedown", "scroll-page-down"),
        ("cmd+shift+return", "zoom-pane"),
    ] {
        assert_eq!(bound(&config, "", key), action(name), "{key}");
    }
    // Menus show an action's first key.
    let first = |name| {
        config
            .key_bindings("")
            .into_iter()
            .find(|(_, bound)| Some(bound.clone()) == action(name))
            .map(|(chord, _)| chord)
    };
    assert_eq!(first("previous-command"), Some(chord("cmd+up")));
    assert_eq!(first("scroll-page-up"), Some(chord("cmd+pageup")));
    assert_eq!(first("clear-scrollback"), None);
    // The ones without a default key can still be bound.
    let loaded = parse(
        "[keybind]\n\"cmd+shift+k\" = \"clear-scrollback\"\n\
         \"ctrl+alt+up\" = \"scroll-line-up\"\n\"ctrl+alt+down\" = \"scroll-line-down\"\n",
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
}

#[test]
fn terminal_app_scrolls_with_control_home_and_end() {
    let terminal = parse("keybind-preset = \"terminal-app\"\n").config;
    assert_eq!(bound(&terminal, "", "ctrl+home"), action("scroll-to-top"));
    assert_eq!(bound(&terminal, "", "ctrl+end"), action("scroll-to-bottom"));
    assert_eq!(bound(&parse("").config, "", "ctrl+home"), None);
    // Menus keep showing ⌘Home.
    let first = terminal
        .key_bindings("")
        .into_iter()
        .find(|(_, bound)| Some(bound.clone()) == action("scroll-to-top"))
        .map(|(chord, _)| chord);
    assert_eq!(first, Some(chord("cmd+home")));
    // A profile's preset takes the global one's place, and the person's own keys win.
    let loaded = parse(
        "keybind-preset = \"terminal-app\"\n[keybind]\n\"ctrl+end\" = \"none\"\n\
         [profile.plain]\nkeybind-preset = \"none\"\n",
    );
    assert_eq!(bound(&loaded.config, "plain", "ctrl+home"), None);
    assert_eq!(bound(&loaded.config, "", "ctrl+end"), None);
}
