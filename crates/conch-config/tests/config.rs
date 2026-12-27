//! The config file: parsing, defaults, validation messages, location and first-launch creation.

use std::ffi::OsString;
use std::path::PathBuf;

use conch_config::{
    ClipboardRead, ClipboardWrite, Config, CursorStyle, DEFAULT_FILE, Loaded, OptionAsAlt,
    ScrollbarVisibility, Severity, ShellIntegration, Theme, config_path, load, load_or_create,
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
unfocused-split-opacity = 0.6
font-ligatures = false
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
    assert!((config.unfocused_split_opacity - 0.6).abs() < f64::EPSILON);
    assert!(!config.font_ligatures);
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
fn the_default_file_documents_every_option_with_its_real_default() {
    let loaded = parse(DEFAULT_FILE);
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    // Uncomment every documented option: the values shown must be the real defaults.
    let mut uncommented = String::new();
    for line in DEFAULT_FILE.lines() {
        let option = Config::KEYS
            .iter()
            .any(|key| line.starts_with(&format!("# {key} = ")));
        uncommented.push_str(if option { &line[2..] } else { line });
        uncommented.push('\n');
    }
    for key in Config::KEYS {
        assert!(
            uncommented
                .lines()
                .any(|l| l.starts_with(&format!("{key} = "))),
            "{key} isn't documented"
        );
    }
    let loaded = parse(&uncommented);
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(loaded.config, Config::default());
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

#[test]
fn options_under_a_section_are_explained() {
    for text in ["[font]\nfont-size = 20\n", "font.size = 20\n"] {
        let loaded = parse(text);
        assert_eq!(
            loaded.diagnostics.len(),
            1,
            "{text}: {:?}",
            loaded.diagnostics
        );
        let message = &loaded.diagnostics[0].message;
        assert!(message.contains("top level"), "{text}: {message}");
    }
}

#[test]
fn a_byte_order_mark_doesnt_shift_columns() {
    let loaded = parse("\u{feff}font-size = \"x\"\n");
    assert_eq!(
        (loaded.diagnostics[0].line, loaded.diagnostics[0].column),
        (1, 13)
    );
}

#[test]
fn messages_show_values_exactly() {
    let loaded = parse("scrollback-lines = 10.0");
    assert!(
        loaded.diagnostics[0].message.ends_with("found 10.0"),
        "{}",
        loaded.diagnostics[0]
    );
    let loaded = parse("font-size = \"a\\nb\"");
    let shown = loaded.diagnostics[0].to_string();
    assert!(!shown.contains('\n') && shown.contains("\\n"), "{shown}");
    assert!(shown.starts_with("1:13: error: `font-size`"), "{shown}");
}

#[test]
fn control_characters_are_rejected_in_names() {
    assert!(parse("font-family = \"Menlo\\u0000\"").has_errors());
    assert!(parse("theme = \"Dra\\ncula\"").has_errors());
}

#[test]
fn range_limits_are_inclusive() {
    for text in [
        "font-size = 4",
        "font-size = 200",
        "scrollback-lines = 0",
        "window-columns = 10",
        "window-rows = 1000",
        "window-padding = 0",
    ] {
        assert!(!parse(text).has_errors(), "{text}");
    }
    assert!(parse("window-rows = 1001").has_errors());
    let loaded = parse("window-padding = -0.0");
    assert!(
        loaded.config.window_padding.is_sign_positive(),
        "-0 is stored as 0"
    );
}

#[test]
fn reloading_never_creates_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let err = load(&path).expect_err("missing");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(!path.exists(), "load must not write the default file");
    std::fs::write(&path, "font-size = 16\n").expect("write");
    assert!((load(&path).expect("load").config.font_size - 16.0).abs() < f64::EPSILON);
}

#[test]
fn a_folder_that_cant_be_written_gives_the_defaults_and_a_warning() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).expect("mkdir");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    let loaded = load_or_create(&locked.join("config.toml")).expect("defaults, not an error");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    assert_eq!(loaded.config, Config::default());
    assert_eq!(loaded.diagnostics.len(), 1, "{:?}", loaded.diagnostics);
    assert_eq!(loaded.diagnostics[0].severity, Severity::Warning);
    assert!(!loaded.has_errors());
}

#[test]
fn read_errors_name_the_file_and_broken_links_are_explained() {
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().join("a-folder");
    std::fs::create_dir(&folder).expect("mkdir");
    let err = load_or_create(&folder).expect_err("a folder isn't a file");
    assert!(err.to_string().contains("a-folder"), "{err}");

    let link = dir.path().join("config.toml");
    std::os::unix::fs::symlink(dir.path().join("missing.toml"), &link).expect("symlink");
    let err = load_or_create(&link).expect_err("broken link");
    assert!(err.to_string().contains("broken symbolic link"), "{err}");

    let target = dir.path().join("real.toml");
    std::fs::write(&target, "font-size = 20\n").expect("write");
    let good = dir.path().join("good-link.toml");
    std::os::unix::fs::symlink(&target, &good).expect("symlink");
    assert!((load_or_create(&good).expect("load").config.font_size - 20.0).abs() < f64::EPSILON);
}

#[test]
fn a_broken_link_as_the_folder_gives_the_defaults_with_a_warning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().join("conch");
    std::os::unix::fs::symlink(dir.path().join("missing-folder"), &folder).expect("symlink");
    let loaded = load_or_create(&folder.join("config.toml")).expect("defaults");
    assert_eq!(loaded.config, Config::default());
    assert_eq!(loaded.diagnostics.len(), 1, "say why the file isn't there");
    assert_eq!(loaded.diagnostics[0].severity, Severity::Warning);
}

#[test]
fn the_unfocused_split_opacity_is_between_0_and_1() {
    assert!((Config::default().unfocused_split_opacity - 0.85).abs() < f64::EPSILON);
    for good in ["0", "1", "0.0", "1.0"] {
        let loaded = parse(&format!("unfocused-split-opacity = {good}\n"));
        assert!(
            loaded.diagnostics.is_empty(),
            "{good}: {:?}",
            loaded.diagnostics
        );
    }
    for bad in ["1.5", "-0.1", "\"dim\"", "nan", "inf"] {
        let loaded = parse(&format!("unfocused-split-opacity = {bad}\n"));
        assert!(loaded.has_errors(), "{bad}");
        assert!((loaded.config.unfocused_split_opacity - 0.85).abs() < f64::EPSILON);
    }
}

#[test]
fn profiles_override_settings_for_new_terminals() {
    let loaded = parse(
        r#"
font-size = 13
default-profile = "work"

[profile.work]
font-family = "Iosevka"
font-size = 15
theme = "Rose Pine"
command = ["/bin/zsh", "-l"]
working-directory = "~/src"
env = { EDITOR = "vim", LANG = "en_GB.UTF-8" }

[profile.plain]
command = "/bin/bash"
"#,
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let config = loaded.config;
    assert!(
        (config.font_size - 13.0).abs() < f64::EPSILON,
        "the top level is unchanged"
    );
    assert_eq!(config.default_profile.as_deref(), Some("work"));
    let names: Vec<&str> = config.profiles.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["work", "plain"], "in the file's order");
    let work = config.profile("work").expect("work");
    assert_eq!(work.font_family.as_deref(), Some("Iosevka"));
    assert_eq!(work.font_size, Some(15.0));
    assert_eq!(work.theme, Some(Theme::Single("Rose Pine".to_owned())));
    assert_eq!(
        work.command,
        Some(vec!["/bin/zsh".to_owned(), "-l".to_owned()])
    );
    assert_eq!(work.working_directory.as_deref(), Some("~/src"));
    assert_eq!(
        work.env,
        vec![
            ("EDITOR".to_owned(), "vim".to_owned()),
            ("LANG".to_owned(), "en_GB.UTF-8".to_owned())
        ]
    );
    let plain = config.profile("plain").expect("plain");
    assert_eq!(plain.command, Some(vec!["/bin/bash".to_owned()]));
    assert_eq!(
        (plain.font_family.as_deref(), plain.theme.as_ref()),
        (None, None)
    );
    assert!(config.profile("nope").is_none());
}

#[test]
fn profile_problems_are_reported_where_they_are() {
    let loaded = parse(
        r#"default-profile = "missing"
[profile.a]
font-size = "big"
colour = "red"
command = []
env = { X = 1 }
[profile.b]
working-directory = 5
"#,
    );
    let at = |line: usize| {
        loaded
            .diagnostics
            .iter()
            .filter(|d| d.line == line)
            .map(|d| (d.severity, d.message.clone()))
            .collect::<Vec<_>>()
    };
    assert!(
        at(1)
            .iter()
            .any(|(s, m)| *s == Severity::Warning && m.contains("missing")),
        "{:?}",
        loaded.diagnostics
    );
    assert!(
        at(3)
            .iter()
            .any(|(s, m)| *s == Severity::Error && m.contains("font-size")),
        "{:?}",
        loaded.diagnostics
    );
    assert!(
        at(4)
            .iter()
            .any(|(s, m)| *s == Severity::Warning && m.contains("colour")),
        "{:?}",
        loaded.diagnostics
    );
    assert!(
        at(5)
            .iter()
            .any(|(s, m)| *s == Severity::Error && m.contains("command")),
        "{:?}",
        loaded.diagnostics
    );
    assert!(
        at(6)
            .iter()
            .any(|(s, m)| *s == Severity::Error && m.contains("env")),
        "{:?}",
        loaded.diagnostics
    );
    assert!(
        at(8)
            .iter()
            .any(|(s, m)| *s == Severity::Error && m.contains("working-directory")),
        "{:?}",
        loaded.diagnostics
    );
    // The good parts of a profile with problems still apply.
    assert_eq!(loaded.config.profiles.len(), 2);
    let not_a_table = parse("profile = 3\n");
    assert!(not_a_table.has_errors(), "{:?}", not_a_table.diagnostics);
}

#[test]
fn profile_names_and_folders_are_checked() {
    let loaded = parse(
        "[profile.\"\"]\nfont-size = 20\n[profile.\"a\\nb\"]\nfont-size = 20\n[profile.\" pad \"]\n\
         font-size = 20\n[profile.ok]\nworking-directory = \"src\"\n",
    );
    let names: Vec<&str> = loaded
        .config
        .profiles
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["ok"],
        "bad names are skipped: {:?}",
        loaded.diagnostics
    );
    let errors = loaded
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    assert_eq!(
        errors, 4,
        "three names and a relative folder: {:?}",
        loaded.diagnostics
    );
    assert_eq!(
        loaded
            .config
            .profile("ok")
            .and_then(|p| p.working_directory.as_deref()),
        None
    );
    for good in ["~", "~/src", "/tmp"] {
        let ok = parse(&format!("[profile.p]\nworking-directory = \"{good}\"\n"));
        assert!(ok.diagnostics.is_empty(), "{good}: {:?}", ok.diagnostics);
    }
}

#[test]
fn windows_are_restored_unless_turned_off() {
    assert!(Config::default().restore_windows);
    let loaded = parse("restore-windows = false\n");
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert!(!loaded.config.restore_windows);
}

#[test]
fn shell_integration_is_automatic_unless_turned_off() {
    assert_eq!(Config::default().shell_integration, ShellIntegration::Auto);
    let loaded = parse("shell-integration = \"none\"\n");
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(loaded.config.shell_integration, ShellIntegration::Disabled);
    let loaded = parse("shell-integration = \"zsh\"\n");
    assert!(loaded.has_errors());
    let message = &loaded.diagnostics[0].message;
    assert!(
        message.contains("\"auto\"") && message.contains("\"none\""),
        "{message}"
    );
    assert_eq!(loaded.config.shell_integration, ShellIntegration::Auto);
}

#[test]
fn command_blocks_and_notifications_have_their_options() {
    let defaults = Config::default();
    assert!(defaults.command_blocks && defaults.program_notifications);
    assert!((defaults.notify_after - 10.0).abs() < f64::EPSILON);
    let loaded = parse("command-blocks = false\nprogram-notifications = false\nnotify-after = 0\n");
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert!(!loaded.config.command_blocks && !loaded.config.program_notifications);
    assert!(loaded.config.notify_after.abs() < f64::EPSILON);
    let loaded = parse("notify-after = -1\n");
    assert!(loaded.has_errors());
    assert!((loaded.config.notify_after - 10.0).abs() < f64::EPSILON);
}

#[test]
fn programs_clipboard_access_has_its_options() {
    let defaults = Config::default();
    assert_eq!(defaults.clipboard_write, ClipboardWrite::Allow);
    assert_eq!(defaults.clipboard_read, ClipboardRead::Ask);
    let loaded = parse("clipboard-write = \"deny\"\nclipboard-read = \"allow\"\n");
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(loaded.config.clipboard_write, ClipboardWrite::Deny);
    assert_eq!(loaded.config.clipboard_read, ClipboardRead::Allow);
    let loaded = parse("clipboard-read = \"deny\"\n");
    assert_eq!(loaded.config.clipboard_read, ClipboardRead::Deny);
    // A mistake keeps the careful default.
    let loaded = parse("clipboard-write = \"ask\"\nclipboard-read = true\n");
    assert_eq!(loaded.diagnostics.len(), 2, "{:?}", loaded.diagnostics);
    assert_eq!(loaded.config.clipboard_write, ClipboardWrite::Allow);
    assert_eq!(loaded.config.clipboard_read, ClipboardRead::Ask);
}

#[test]
fn the_scrollbar_can_be_turned_off() {
    assert_eq!(Config::default().scrollbar, ScrollbarVisibility::System);
    let loaded = parse("scrollbar = \"never\"\n");
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(loaded.config.scrollbar, ScrollbarVisibility::Never);
    let loaded = parse("scrollbar = \"always\"\n");
    assert!(loaded.has_errors());
    let message = &loaded.diagnostics[0].message;
    assert!(
        message.contains("\"system\"") && message.contains("\"never\""),
        "{message}"
    );
    assert_eq!(loaded.config.scrollbar, ScrollbarVisibility::System);
}
