//! Themes: the theme file format (Ghostty's), the bundled themes, and finding a theme by name.

use conch_config::theme::{BUNDLED, Color, ThemeColors, find_theme, parse_theme};

#[test]
fn every_bundled_theme_has_a_full_set_of_colours() {
    assert_eq!(BUNDLED.len(), 10);
    for (name, text) in BUNDLED {
        let theme = parse_theme(text).unwrap_or_else(|err| panic!("{name}: {err}"));
        assert!(
            theme.background.is_some() && theme.foreground.is_some(),
            "{name}"
        );
        assert!(
            theme.palette[..16].iter().all(Option::is_some),
            "{name}: 16 ANSI colours"
        );
        assert!(theme.selection_background.is_some(), "{name}");
    }
}

#[test]
fn the_theme_format() {
    let theme = parse_theme(
        "# a comment\n\npalette = 1=#ff0000\npalette = 255 = 00ff00\nbackground = #102030\nforeground=#FFFFFF\ncursor-color = #abcdef\ncursor-text = #000000\nselection-background = #333333\nselection-foreground = #eeeeee\nfont-family = Menlo\n",
    )
    .expect("valid");
    assert_eq!(theme.palette[1], Some(Color { r: 255, g: 0, b: 0 }));
    assert_eq!(theme.palette[255], Some(Color { r: 0, g: 255, b: 0 }));
    assert_eq!(theme.palette[0], None);
    assert_eq!(
        theme.background,
        Some(Color {
            r: 0x10,
            g: 0x20,
            b: 0x30
        })
    );
    assert_eq!(
        theme.foreground,
        Some(Color {
            r: 255,
            g: 255,
            b: 255
        })
    );
    assert_eq!(
        theme.cursor,
        Some(Color {
            r: 0xab,
            g: 0xcd,
            b: 0xef
        })
    );
    assert_eq!(theme.cursor_text, Some(Color { r: 0, g: 0, b: 0 }));
    assert_eq!(
        theme.selection_background,
        Some(Color {
            r: 0x33,
            g: 0x33,
            b: 0x33
        })
    );
    assert_eq!(
        theme.selection_foreground,
        Some(Color {
            r: 0xee,
            g: 0xee,
            b: 0xee
        })
    );
}

#[test]
fn bad_lines_are_reported_with_their_line_number() {
    for (text, line) in [
        ("background = #12345\n", 1),
        ("foreground = #ffffff\npalette = 256=#ffffff\n", 2),
        ("\n\npalette = x=#ffffff\n", 3),
        ("background = red\n", 1),
        ("just words\n", 1),
    ] {
        let err = parse_theme(text).expect_err(text);
        assert!(err.starts_with(&format!("line {line}:")), "{text:?}: {err}");
    }
}

#[test]
fn finding_themes_by_name() {
    assert_eq!(
        find_theme("default", None).expect("default"),
        ThemeColors::default()
    );
    let mocha = find_theme("Catppuccin Mocha", None).expect("bundled");
    assert!(mocha.background.is_some());
    assert_eq!(
        find_theme("catppuccin mocha", None).expect("any case"),
        mocha
    );
    let err = find_theme("No Such Theme", None).expect_err("unknown");
    assert!(
        err.contains("No Such Theme") && err.contains("Rose Pine"),
        "{err}"
    );
}

#[test]
fn a_users_theme_file_wins_over_a_bundled_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("Rose Pine"), "background = #010203\n").expect("write");
    std::fs::write(dir.path().join("Mine"), "foreground = #0a0b0c\n").expect("write");
    let rose = find_theme("Rose Pine", Some(dir.path())).expect("user's");
    assert_eq!(rose.background, Some(Color { r: 1, g: 2, b: 3 }));
    let mine = find_theme("Mine", Some(dir.path())).expect("user's own");
    assert_eq!(
        mine.foreground,
        Some(Color {
            r: 10,
            g: 11,
            b: 12
        })
    );
    let err = find_theme("Broken", Some(dir.path())).expect_err("missing");
    assert!(err.contains("Broken"), "{err}");
    std::fs::write(dir.path().join("Broken"), "background = nope\n").expect("write");
    let err = find_theme("Broken", Some(dir.path())).expect_err("invalid");
    assert!(err.contains("line 1"), "{err}");
}

#[test]
fn theme_names_cant_reach_other_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let themes = dir.path().join("themes");
    std::fs::create_dir(&themes).expect("mkdir");
    std::fs::write(dir.path().join("secret"), "background = #ffffff\n").expect("write");
    for name in ["../secret", "/etc/hosts", ".hidden", "a/b", "nul\0byte"] {
        assert!(find_theme(name, Some(&themes)).is_err(), "{name:?}");
    }
}

#[test]
fn more_of_ghosttys_theme_format_is_accepted() {
    let theme = parse_theme(
        "\u{feff}background = #123\nforeground = \"#a0b0c0\"\ncursor-color =\ncursor-text = cell-background\nselection-foreground = cell-foreground\nselection-background = 'abcdef'\r\n",
    )
    .expect("valid");
    assert_eq!(
        theme.background,
        Some(Color {
            r: 0x11,
            g: 0x22,
            b: 0x33
        }),
        "#rgb, after a BOM"
    );
    assert_eq!(
        theme.foreground,
        Some(Color {
            r: 0xa0,
            g: 0xb0,
            b: 0xc0
        }),
        "quoted"
    );
    assert_eq!(theme.cursor, None, "empty: unset");
    assert_eq!(theme.cursor_text, None, "cell-background: Conch's default");
    assert_eq!(
        theme.selection_foreground, None,
        "cell-foreground: Conch's default"
    );
    assert_eq!(
        theme.selection_background,
        Some(Color {
            r: 0xab,
            g: 0xcd,
            b: 0xef
        })
    );
}

#[test]
fn colours_are_only_hex_digits() {
    for value in ["#+1+2+3", "#12345g", "#1234", "# 123456"] {
        assert!(
            parse_theme(&format!("background = {value}\n")).is_err(),
            "{value:?}"
        );
    }
}

#[test]
fn errors_quote_at_most_a_short_piece_of_the_line() {
    let long = "x".repeat(5000);
    let err = parse_theme(&format!("background = {long}\n")).expect_err("invalid");
    assert!(err.len() < 200, "{} bytes", err.len());
}

#[test]
fn a_huge_theme_file_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut text = "background = #010203\n".to_owned();
    text.push_str(&"# padding\n".repeat(20_000));
    std::fs::write(dir.path().join("Big"), text).expect("write");
    let err = find_theme("Big", Some(dir.path())).expect_err("too big");
    assert!(err.contains("Big") && err.contains("large"), "{err}");
}
