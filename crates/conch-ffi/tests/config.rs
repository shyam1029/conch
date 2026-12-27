//! The app's config: loading at launch, reloading (keeping the last good config), and the values
//! terminals and the view use. Each nextest test runs in its own process, so the process-wide
//! current config doesn't leak between tests.

use std::sync::{Mutex, MutexGuard, PoisonError};

use conch_core::ClipboardAccess;
use conch_ffi::config::{self, ConfigReport};

/// The config in effect is process-wide: tests take turns (nextest runs each in its own process,
/// plain `cargo test` runs them on threads of one process).
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write(path: &std::path::Path, text: &str) {
    std::fs::write(path, text).expect("write config");
}

#[test]
fn launch_creates_the_file_and_applies_the_defaults() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("conch").join("config.toml");
    let report: ConfigReport = config::load_at_launch_from(&path);
    assert!(path.exists(), "the commented default file is written");
    assert!(
        report.applied() && !report.has_errors(),
        "{}",
        report.messages()
    );
    assert!(config::copy_on_select() && config::confirm_paste());
}

#[test]
fn launch_applies_a_file_with_errors_as_far_as_it_is_valid() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "copy-on-select = false\nfont-size = \"big\"\n");
    let report = config::load_at_launch_from(&path);
    assert!(report.has_errors() && report.applied());
    assert!(report.messages().contains("2:13"), "{}", report.messages());
    assert!(!config::copy_on_select(), "the valid option applies");
}

#[test]
fn reload_keeps_the_last_good_config_while_the_file_has_errors() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "copy-on-select = false\n");
    config::load_at_launch_from(&path);
    assert!(!config::copy_on_select());

    write(&path, "copy-on-select = 3\nconfirm-paste = false\n");
    let report = config::reload_from(&path);
    assert!(
        report.has_errors() && !report.applied(),
        "{}",
        report.messages()
    );
    assert!(
        !config::copy_on_select() && config::confirm_paste(),
        "nothing from the bad file"
    );

    write(&path, "copy-on-select = true\n");
    let report = config::reload_from(&path);
    assert!(report.applied() && !report.has_errors());
    assert!(config::copy_on_select());
}

#[test]
fn reload_never_creates_the_file_and_keeps_the_config_when_it_is_missing() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "confirm-paste = false\n");
    config::load_at_launch_from(&path);
    std::fs::remove_file(&path).expect("remove");
    let report = config::reload_from(&path);
    assert!(!report.applied(), "{}", report.messages());
    assert!(!path.exists(), "reloading must not write the default file");
    assert!(!config::confirm_paste(), "the current config stays");
    assert!(
        report.messages().contains("config.toml"),
        "{}",
        report.messages()
    );
}

#[test]
fn terminal_settings_follow_the_config() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(
        &path,
        "scrollback-lines = 500\ncursor-style = \"underline\"\ncursor-blink = false\noption-as-alt = \"right\"\n",
    );
    config::load_at_launch_from(&path);
    let settings = config::terminal_settings("");
    assert_eq!(settings.scrollback_lines, 500);
    assert_eq!(settings.cursor_style, conch_vt::CursorStyle::Underline);
    assert!(!settings.cursor_blink);
    assert_eq!(settings.option_as_alt, conch_vt::OptionAsAlt::Right);
}

#[test]
fn a_reload_with_only_warnings_applies() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "confirm-paste = true\n");
    config::load_at_launch_from(&path);
    write(&path, "confirm-paste = false\nunknown-thing = 1\n");
    let report = config::reload_from(&path);
    assert!(
        report.applied() && !report.has_errors(),
        "{}",
        report.messages()
    );
    assert!(!config::confirm_paste());
}

#[test]
fn an_empty_file_on_reload_keeps_the_settings() {
    // Caught half-way through a save, an empty file would otherwise reset everything.
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "confirm-paste = false\n");
    config::load_at_launch_from(&path);
    write(&path, "  \n");
    let report = config::reload_from(&path);
    assert!(!report.applied(), "{}", report.messages());
    assert!(!config::confirm_paste());
}

#[test]
fn without_a_home_folder_nothing_is_touched() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "confirm-paste = false\n");
    config::load_at_launch_from(&path);
    let report = config::no_home();
    assert!(
        report.has_errors() && !report.applied(),
        "{}",
        report.messages()
    );
    assert!(!config::confirm_paste(), "the config in effect stays");
}

#[test]
fn creating_the_file_for_opening_doesnt_change_the_settings() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("conch").join("config.toml");
    let existing = dir.path().join("existing.toml");
    write(&existing, "confirm-paste = false\n");
    config::load_at_launch_from(&existing);
    config::create_if_missing(&path).expect("create");
    assert!(path.exists());
    assert!(
        !config::confirm_paste(),
        "creating the file isn't loading it"
    );
}

#[test]
fn a_font_that_isnt_installed_is_a_warning() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "font-family = \"No Such Font Xyzzy\"\n");
    let report = config::load_at_launch_from(&path);
    assert!(
        !report.has_errors() && report.applied(),
        "{}",
        report.messages()
    );
    assert!(
        report.messages().contains("No Such Font Xyzzy"),
        "{}",
        report.messages()
    );
    write(&path, "font-family = \"Menlo\"\n");
    assert_eq!(config::reload_from(&path).messages(), "");
}

#[test]
fn a_rejected_file_doesnt_warn_about_its_font() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "font-family = \"Menlo\"\n");
    config::load_at_launch_from(&path);
    write(
        &path,
        "font-family = \"No Such Font Xyzzy\"\nfont-size = \"big\"\n",
    );
    let report = config::reload_from(&path);
    assert!(!report.applied());
    assert!(
        !report.messages().contains("No Such Font"),
        "{}",
        report.messages()
    );
}

#[test]
fn a_bundled_theme_colours_the_terminal_and_the_selection() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "theme = \"Rose Pine\"\n");
    let report = config::load_at_launch_from(&path);
    assert_eq!(report.messages(), "", "a known theme");
    let settings = config::terminal_settings("");
    assert_eq!(
        settings.colors.background,
        Some(conch_vt::Rgb {
            r: 0x19,
            g: 0x17,
            b: 0x24
        })
    );
    assert_eq!(
        settings.colors.palette[1],
        Some(conch_vt::Rgb {
            r: 0xeb,
            g: 0x6f,
            b: 0x92
        })
    );
    let overrides = config::theme_overrides("");
    assert_eq!(
        overrides.selection_background,
        Some(conch_vt::Rgb {
            r: 0x40,
            g: 0x3d,
            b: 0x52
        })
    );
}

#[test]
fn a_theme_pair_follows_the_appearance() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "theme = \"light:Rose Pine Dawn,dark:Rose Pine\"\n");
    config::set_dark_appearance(false);
    config::load_at_launch_from(&path);
    let light = config::terminal_settings("").colors.background;
    config::set_dark_appearance(true);
    let dark = config::terminal_settings("").colors.background;
    assert_eq!(
        dark,
        Some(conch_vt::Rgb {
            r: 0x19,
            g: 0x17,
            b: 0x24
        })
    );
    assert_ne!(light, dark);
}

#[test]
fn an_unknown_theme_warns_and_keeps_the_default_colours() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "theme = \"No Such Theme\"\n");
    let report = config::load_at_launch_from(&path);
    assert!(!report.has_errors() && report.applied());
    assert!(
        report.messages().contains("No Such Theme"),
        "{}",
        report.messages()
    );
    assert_eq!(
        config::terminal_settings("").colors,
        conch_vt::TerminalColors::default()
    );
}

#[test]
fn a_theme_file_next_to_the_config_is_found() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    std::fs::create_dir(dir.path().join("themes")).expect("mkdir");
    write(
        &dir.path().join("themes").join("Mine"),
        "background = #010203\n",
    );
    write(&path, "theme = \"Mine\"\n");
    let report = config::load_at_launch_from(&path);
    assert_eq!(report.messages(), "");
    assert_eq!(
        config::terminal_settings("").colors.background,
        Some(conch_vt::Rgb { r: 1, g: 2, b: 3 })
    );
}

#[test]
fn every_theme_colour_goes_to_its_place() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    std::fs::create_dir(dir.path().join("themes")).expect("mkdir");
    write(
        &dir.path().join("themes").join("Seven"),
        "background = #000001\nforeground = #000002\ncursor-color = #000003\ncursor-text = #000004\nselection-background = #000005\nselection-foreground = #000006\npalette = 9=#000007\n",
    );
    write(&path, "theme = \"Seven\"\n");
    assert_eq!(config::load_at_launch_from(&path).messages(), "");
    let rgb = |b| Some(conch_vt::Rgb { r: 0, g: 0, b });
    let colors = config::terminal_settings("").colors;
    assert_eq!(
        (
            colors.background,
            colors.foreground,
            colors.cursor,
            colors.palette[9]
        ),
        (rgb(1), rgb(2), rgb(3), rgb(7))
    );
    assert_eq!(colors.palette[1], None);
    let overrides = config::theme_overrides("");
    assert_eq!(
        (
            overrides.cursor_text,
            overrides.selection_background,
            overrides.selection_foreground
        ),
        (rgb(4), rgb(5), rgb(6))
    );
}

#[test]
fn both_halves_of_a_theme_pair_are_checked() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "theme = \"light:Rose Pine Dawn,dark:Rose Pyne\"\n");
    config::set_dark_appearance(false);
    let report = config::load_at_launch_from(&path);
    assert!(
        report.messages().contains("Rose Pyne"),
        "{}",
        report.messages()
    );
}

#[test]
fn theme_files_are_read_once_per_load() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let theme = dir.path().join("themes").join("Mine");
    std::fs::create_dir(dir.path().join("themes")).expect("mkdir");
    write(&theme, "background = #010101\n");
    write(&path, "theme = \"Mine\"\n");
    config::load_at_launch_from(&path);
    // Changed (or half-saved) after loading: what's in effect stays until the next reload.
    write(&theme, "background = nope\n");
    let rgb = Some(conch_vt::Rgb { r: 1, g: 1, b: 1 });
    assert_eq!(config::terminal_settings("").colors.background, rgb);
    write(&theme, "background = #020202\n");
    config::reload_from(&path);
    let rgb = Some(conch_vt::Rgb { r: 2, g: 2, b: 2 });
    assert_eq!(config::terminal_settings("").colors.background, rgb);
}

#[test]
fn a_new_window_fits_the_configured_columns_and_rows() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    for (font_size, padding) in [
        (13.0, 4.0),
        (14.0, 6.0),
        (11.5, 2.5),
        (17.0, 0.0),
        (9.0, 10.0),
    ] {
        write(
            &path,
            &format!(
                "window-columns = 100\nwindow-rows = 30\nwindow-padding = {padding}\n\
                 font-size = {font_size}\n"
            ),
        );
        config::load_at_launch_from(&path);
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let size = config::window_content_size(scale, "");
            // As the view measures itself: points to pixels, rounded.
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "small positive sizes"
            )]
            let (w_px, h_px) = (
                (size.width * scale).round() as u32,
                (size.height * scale).round() as u32,
            );
            let cell = conch_font::FontSet::new("Menlo", font_size * scale).metrics();
            let grid = conch_render::grid_for(w_px, h_px, scale, padding, &cell);
            let context = format!(
                "{font_size} pt, padding {padding}, at {scale}x: {} x {} pt",
                size.width, size.height
            );
            assert_eq!((grid.cols, grid.rows), (100, 30), "{context}");
            // No more than a pixel or so beyond the cells and padding.
            let pad = conch_render::padding_px(padding, scale);
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "1 to 3"
            )]
            let slack = scale.ceil() as u32;
            assert!(w_px - (100 * cell.width + 2 * pad) <= slack, "{context}");
            assert!(h_px - (30 * cell.height + 2 * pad) <= slack, "{context}");
        }
    }
}

#[test]
fn the_unfocused_split_opacity_reaches_the_app() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "unfocused-split-opacity = 0.5\n");
    config::load_at_launch_from(&path);
    assert!((config::unfocused_split_opacity() - 0.5).abs() < f64::EPSILON);
}

#[test]
fn the_themes_background_reaches_the_app() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "theme = \"default\"\n");
    config::load_at_launch_from(&path);
    assert_eq!(config::background_rgb(""), 0x00_0000);
    write(&path, "theme = \"Rose Pine\"\n");
    config::reload_from(&path);
    assert_eq!(config::background_rgb(""), 0x19_1724);
}

#[test]
fn each_profiles_background_is_its_themes() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(
        &path,
        "theme = \"default\"\n[profile.work]\ntheme = \"Rose Pine\"\n[profile.plain]\n",
    );
    config::load_at_launch_from(&path);
    assert_eq!(config::background_rgb("work"), 0x19_1724);
    assert_eq!(config::background_rgb("plain"), 0x00_0000);
    assert_eq!(config::background_rgb("gone"), 0x00_0000);
}

#[test]
fn font_ligatures_reach_the_renderer_setting() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "font-ligatures = false\n");
    config::load_at_launch_from(&path);
    assert!(!config::font_ligatures());
    write(&path, "font-ligatures = true\n");
    config::reload_from(&path);
    assert!(config::font_ligatures());
}

#[test]
fn a_profile_sets_the_font_theme_and_program() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let work_dir = dir.path().canonicalize().expect("folder");
    write(
        &path,
        &format!(
            "font-size = 13\n[profile.work]\nfont-size = 17\ntheme = \"Rose Pine\"\n\
             command = [\"/bin/echo\", \"hello\"]\nworking-directory = \"{}\"\n\
             env = {{ CONCH_TEST = \"yes\" }}\n",
            work_dir.display()
        ),
    );
    assert_eq!(config::load_at_launch_from(&path).messages(), "");
    assert_eq!(config::profile_names(), ["work"]);
    assert!((config::profile_font("work").1 - 17.0).abs() < f64::EPSILON);
    assert!(
        (config::profile_font("").1 - 13.0).abs() < f64::EPSILON,
        "the top level"
    );
    assert!(
        (config::profile_font("nope").1 - 13.0).abs() < f64::EPSILON,
        "unknown: top level"
    );
    let rose = Some(conch_vt::Rgb {
        r: 0x19,
        g: 0x17,
        b: 0x24,
    });
    assert_eq!(config::terminal_settings("work").colors.background, rose);
    assert_eq!(config::terminal_settings("").colors.background, None);
    assert!(
        config::theme_overrides("work")
            .selection_background
            .is_some()
    );
    let command = config::profile_command("work");
    assert_eq!(command.get_program(), "/bin/echo");
    assert_eq!(command.get_args().collect::<Vec<_>>(), ["hello"]);
    assert_eq!(command.get_current_dir(), Some(work_dir.as_path()));
    assert!(
        command
            .get_envs()
            .any(|(k, v)| k == "CONCH_TEST" && v == Some("yes".as_ref()))
    );
    let shell = config::profile_command("");
    assert!(
        shell.get_envs().any(|(k, _)| k == "TERM"),
        "the login shell"
    );
}

#[test]
fn a_profiles_folder_can_start_from_home_and_the_default_profile_is_known() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(
        &path,
        "default-profile = \"p\"\n[profile.p]\nworking-directory = \"~\"\n",
    );
    config::load_at_launch_from(&path);
    assert_eq!(config::default_profile(), "p");
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .expect("HOME");
    assert_eq!(
        config::profile_command("p").get_current_dir(),
        Some(home.as_path())
    );
}

#[test]
fn a_profile_whose_program_cant_be_found_warns_and_uses_the_login_shell() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    let missing = dir.path().join("nope");
    write(
        &path,
        &format!(
            "[profile.gone]\ncommand = \"no-such-program-xyzzy\"\nfont-family = \"No Such Font Xyzzy\"\n\
             working-directory = \"{}\"\n[profile.sh]\ncommand = [\"sh\", \"-c\", \"exit\"]\n",
            missing.display()
        ),
    );
    let report = config::load_at_launch_from(&path);
    let messages = report.messages();
    assert!(messages.contains("no-such-program-xyzzy"), "{messages}");
    assert!(
        messages.contains("[profile.gone]") && messages.contains("No Such Font Xyzzy"),
        "{messages}"
    );
    assert!(
        messages.contains(&missing.display().to_string()),
        "{messages}"
    );
    let command = config::profile_command("gone");
    assert!(
        command.get_envs().any(|(k, _)| k == "TERM"),
        "falls back to the login shell"
    );
    assert_ne!(command.get_program(), "no-such-program-xyzzy");
    // A bare name is found on the PATH (here sh, in /bin), and named for the title.
    let sh = config::profile_command("sh");
    assert_eq!(sh.get_program(), "/bin/sh");
    assert_eq!(config::profile_program("sh"), "sh");
    assert_eq!(config::profile_program("gone"), "", "no usable command");
    assert_eq!(config::profile_program(""), "");
}

#[test]
fn a_relative_program_path_isnt_used() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(&path, "[profile.r]\ncommand = \"./run\"\n");
    let report = config::load_at_launch_from(&path);
    assert!(report.messages().contains("./run"), "{}", report.messages());
    assert_eq!(config::profile_program("r"), "");
}

#[test]
fn the_clipboard_settings_reach_the_terminal_and_follow_a_reload() {
    let _turn = turn();
    let folder = tempfile::tempdir().expect("temp dir");
    let path = folder.path().join("config.toml");
    write(&path, "");
    config::load_at_launch_from(&path);
    let settings = config::terminal_settings("");
    assert!(settings.clipboard_write);
    assert_eq!(settings.clipboard_read, ClipboardAccess::Ask);
    write(
        &path,
        "clipboard-write = \"deny\"\nclipboard-read = \"allow\"\n",
    );
    assert!(config::reload_from(&path).applied());
    let settings = config::terminal_settings("");
    assert!(!settings.clipboard_write);
    assert_eq!(settings.clipboard_read, ClipboardAccess::Allow);
    write(&path, "clipboard-read = \"deny\"\n");
    config::reload_from(&path);
    assert_eq!(
        config::terminal_settings("").clipboard_read,
        ClipboardAccess::Deny
    );
}

#[test]
fn the_key_table_is_flat_for_the_app() {
    let _turn = turn();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(
        &path,
        "[keybind]\n\"cmd+k\" = \"find\"\n[profile.raw]\nkeybind-preset = \"none\"\n",
    );
    config::load_at_launch_from(&path);
    let row = |profile: &str, modifiers: u8, key_code: u16, character: &str| {
        config::key_bindings(profile)
            .into_iter()
            .find(|e| {
                e.modifiers() == modifiers && e.key_code() == key_code && e.character() == character
            })
            .map(|e| (e.action(), e.text()))
    };
    // ⌘ is 1, ⌥ is 4; named keys carry their key code (⌥← is 123), others their character.
    let find = Some(("find".to_owned(), String::new()));
    assert_eq!(row("", 1, 0, "k"), find);
    assert_eq!(row("raw", 1, 0, "k"), find);
    assert_eq!(
        row("", 4, 123, ""),
        Some((String::new(), "\u{1b}b".to_owned()))
    );
    assert_eq!(row("raw", 4, 123, ""), None);
}
