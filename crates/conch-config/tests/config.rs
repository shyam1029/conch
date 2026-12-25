//! The config file: parsing, defaults, validation messages, location and first-launch creation.

use std::ffi::OsString;
use std::path::PathBuf;

use conch_config::{
    Config, CursorStyle, DEFAULT_FILE, Loaded, OptionAsAlt, Severity, Theme, config_path,
    load_or_create,
};

fn parse(text: &str) -> Loaded {
    Config::parse(text)
}

#[test]
fn an_empty_file_gives_the_defaults() {
    let loaded = parse("");
    assert_eq!(loaded.config, Config::default());
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
}

#[test]
fn the_defaults() {
    let config = Config::default();
    assert_eq!(config.font_family, "Menlo");
    assert!((config.font_size - 13.0).abs() < f64::EPSILON);
    assert_eq!(config.theme, Theme::Single("default".to_owned()));
    assert_eq!(config.cursor_style, CursorStyle::Block);
    assert!(config.cursor_blink);
    assert_eq!(config.scrollback_lines, 10_000);
    assert!((config.window_padding - 4.0).abs() < f64::EPSILON);
    assert_eq!((config.window_columns, config.window_rows), (80, 24));
    assert!(config.copy_on_select);
    assert_eq!(config.option_as_alt, OptionAsAlt::No);
    assert!(config.confirm_paste);
}

#[test]
fn every_option_can_be_set() {
    let loaded = parse(
        r#"
font-family = "JetBrains Mono"
font-size = 15.5
theme = "light:Solarized Light,dark:Solarized Dark"
cursor-style = "bar"
cursor-blink = false
scrollback-lines = 50000
window-padding = 8
window-columns = 120
window-rows = 40
copy-on-select = false
option-as-alt = "left"
confirm-paste = false
"#,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let config = loaded.config;
    assert_eq!(config.font_family, "JetBrains Mono");
    assert!((config.font_size - 15.5).abs() < f64::EPSILON);
    assert_eq!(
        config.theme,
        Theme::Pair {
            light: "Solarized Light".to_owned(),
            dark: "Solarized Dark".to_owned()
        }
    );
    assert_eq!(config.cursor_style, CursorStyle::Bar);
    assert!(!config.cursor_blink);
    assert_eq!(config.scrollback_lines, 50_000);
    assert!(
        (config.window_padding - 8.0).abs() < f64::EPSILON,
        "integers are fine for sizes"
    );
    assert_eq!((config.window_columns, config.window_rows), (120, 40));
    assert!(!config.copy_on_select);
    assert_eq!(config.option_as_alt, OptionAsAlt::Left);
    assert!(!config.confirm_paste);
}

#[test]
fn a_wrong_value_is_an_error_at_its_place_and_that_option_keeps_its_default() {
    let loaded = parse("font-family = \"Fira Code\"\nfont-size = \"big\"\n");
    assert_eq!(
        loaded.config.font_family, "Fira Code",
        "the rest still applies"
    );
    assert!((loaded.config.font_size - 13.0).abs() < f64::EPSILON);
    assert!(loaded.has_errors());
    let error = &loaded.diagnostics[0];
    assert_eq!(error.severity, Severity::Error);
    assert_eq!((error.line, error.column), (2, 13), "{error:?}");
    assert!(error.message.contains("font-size"), "{}", error.message);
}

#[test]
fn values_out_of_range_are_errors() {
    for text in [
        "font-size = 1000",
        "font-size = 0",
        "scrollback-lines = -5",
        "window-columns = 3",
        "window-padding = -1",
    ] {
        let loaded = parse(text);
        assert!(loaded.has_errors(), "{text}: {:?}", loaded.diagnostics);
        assert_eq!(loaded.config, Config::default(), "{text}");
    }
}

#[test]
fn a_choice_lists_what_is_allowed() {
    let loaded = parse("cursor-style = \"triangle\"");
    let message = &loaded.diagnostics[0].message;
    for choice in ["block", "bar", "underline"] {
        assert!(message.contains(choice), "{message}");
    }
    let loaded = parse("option-as-alt = \"sometimes\"");
    let message = &loaded.diagnostics[0].message;
    for choice in ["no", "left", "right", "both"] {
        assert!(message.contains(choice), "{message}");
    }
}

#[test]
fn a_theme_pair_needs_both_halves() {
    for text in [
        "theme = \"light:Only Light\"",
        "theme = \"dark:X,dusk:Y\"",
        "theme = \"\"",
    ] {
        assert!(parse(text).has_errors(), "{text}");
    }
    let loaded = parse("theme = \"dark: Dracula , light: GitHub Light\"");
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    assert_eq!(
        loaded.config.theme,
        Theme::Pair {
            light: "GitHub Light".to_owned(),
            dark: "Dracula".to_owned()
        }
    );
}

#[test]
fn unknown_keys_are_warnings_not_errors() {
    let loaded = parse("font-size = 14\nfont-sise = 15\n[colors]\nred = 1\n");
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    assert!((loaded.config.font_size - 14.0).abs() < f64::EPSILON);
    let warnings: Vec<_> = loaded
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .collect();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert_eq!((warnings[0].line, warnings[0].column), (2, 1));
    assert!(
        warnings[0].message.contains("font-sise"),
        "{}",
        warnings[0].message
    );
}

#[test]
fn a_syntax_error_is_one_error_with_its_place_and_all_defaults() {
    let loaded = parse("font-size = 14\ntheme = \"unterminated\n");
    assert!(loaded.has_errors());
    assert_eq!(loaded.config, Config::default());
    assert_eq!(loaded.diagnostics.len(), 1, "{:?}", loaded.diagnostics);
    assert_eq!(loaded.diagnostics[0].line, 2, "{:?}", loaded.diagnostics);
}

#[test]
fn the_default_file_documents_every_option_and_parses_to_the_defaults() {
    let loaded = parse(DEFAULT_FILE);
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(loaded.config, Config::default());
    for key in Config::KEYS {
        assert!(
            DEFAULT_FILE.contains(&format!("# {key} = ")),
            "{key} isn't documented"
        );
    }
}

#[test]
fn the_file_lives_in_the_xdg_config_folder() {
    let home: Vec<(OsString, OsString)> = vec![("HOME".into(), "/Users/me".into())];
    assert_eq!(
        config_path(home.clone()),
        Some(PathBuf::from("/Users/me/.config/conch/config.toml"))
    );
    let mut xdg = home.clone();
    xdg.push(("XDG_CONFIG_HOME".into(), "/tmp/cfg".into()));
    assert_eq!(
        config_path(xdg),
        Some(PathBuf::from("/tmp/cfg/conch/config.toml"))
    );
    // A relative XDG_CONFIG_HOME is ignored, as the XDG spec says.
    let mut relative = home;
    relative.push(("XDG_CONFIG_HOME".into(), "cfg".into()));
    assert_eq!(
        config_path(relative),
        Some(PathBuf::from("/Users/me/.config/conch/config.toml"))
    );
    assert_eq!(config_path(Vec::<(OsString, OsString)>::new()), None);
}

#[test]
fn first_launch_writes_the_commented_defaults_and_later_launches_read_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("conch").join("config.toml");
    let loaded = load_or_create(&path).expect("create");
    assert_eq!(loaded.config, Config::default());
    assert_eq!(std::fs::read_to_string(&path).expect("read"), DEFAULT_FILE);

    std::fs::write(&path, "font-size = 18\n").expect("write");
    let loaded = load_or_create(&path).expect("load");
    assert!((loaded.config.font_size - 18.0).abs() < f64::EPSILON);
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "font-size = 18\n",
        "an existing file is never rewritten"
    );
}
