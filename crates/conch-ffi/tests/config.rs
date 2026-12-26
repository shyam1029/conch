//! The app's config: loading at launch, reloading (keeping the last good config), and the values
//! terminals and the view use. Each nextest test runs in its own process, so the process-wide
//! current config doesn't leak between tests.

use conch_ffi::config::{self, ConfigReport};

fn write(path: &std::path::Path, text: &str) {
    std::fs::write(path, text).expect("write config");
}

#[test]
fn launch_creates_the_file_and_applies_the_defaults() {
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
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    write(
        &path,
        "scrollback-lines = 500\ncursor-style = \"underline\"\ncursor-blink = false\noption-as-alt = \"right\"\n",
    );
    config::load_at_launch_from(&path);
    let settings = config::terminal_settings();
    assert_eq!(settings.scrollback_lines, 500);
    assert_eq!(settings.cursor_style, conch_vt::CursorStyle::Underline);
    assert!(!settings.cursor_blink);
    assert_eq!(settings.option_as_alt, conch_vt::OptionAsAlt::Right);
}
