//! The terminal surface following config changes (font size, padding). These tests change the
//! process-wide config, so they live in their own test binary (process) and take turns.

use std::process::Command;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use conch_ffi::TerminalSurface;
use conch_render::{GpuContext, GpuError};
use objc2_quartz_core::CAMetalLayer;

/// Whether this machine has a GPU; without one the test is skipped, unless CI requires it.
fn has_gpu() -> bool {
    match GpuContext::new() {
        Ok(_) => true,
        Err(GpuError::NoDevice) if std::env::var_os("CONCH_REQUIRE_METAL").is_none() => {
            eprintln!("no Metal device: test skipped");
            false
        }
        Err(err) => panic!("Metal unavailable: {err}"),
    }
}

fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn sh(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]);
    command
}

/// The config is process-wide: these tests take turns for their whole run.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Loads `text` as the config in effect (the process-wide config the surface reads).
fn use_config(dir: &tempfile::TempDir, text: &str) {
    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).expect("write config");
    conch_ffi::config::load_at_launch_from(&path);
}

#[test]
fn a_reloaded_config_changes_the_font_size_and_padding_live() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    use_config(&dir, "font-size = 13\nwindow-padding = 4\n");
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("sleep 5"));
    assert!(eventually(|| surface.columns() > 0), "grid known");
    let normal = surface.columns();
    use_config(&dir, "font-size = 20\nwindow-padding = 4\n");
    surface.apply_config();
    assert!(
        eventually(|| surface.columns() < normal),
        "bigger font from the config"
    );
    let bigger = surface.columns();
    use_config(&dir, "font-size = 20\nwindow-padding = 40\n");
    surface.apply_config();
    assert!(
        eventually(|| surface.columns() < bigger),
        "more padding, fewer columns"
    );
}

#[test]
fn a_size_set_in_one_terminal_outlives_reloads_until_reset() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    use_config(&dir, "font-size = 13\n");
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("sleep 5"));
    assert!(eventually(|| surface.columns() > 0), "grid known");
    let normal = surface.columns();
    surface.adjust_font_size(7);
    assert!(
        eventually(|| surface.columns() < normal),
        "bigger text applied"
    );
    let pinned = surface.columns();
    use_config(&dir, "font-size = 11\n");
    surface.apply_config();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(surface.columns(), pinned, "the terminal's own size stays");
    surface.reset_font_size();
    assert!(
        eventually(|| surface.columns() > pinned),
        "back to the config's 11 pt"
    );
}

#[test]
fn stepping_back_to_the_config_size_follows_the_config_again() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    use_config(&dir, "font-size = 13\n");
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("sleep 5"));
    assert!(eventually(|| surface.columns() > 0), "grid known");
    let normal = surface.columns();
    surface.adjust_font_size(1);
    surface.adjust_font_size(-1);
    use_config(&dir, "font-size = 20\n");
    surface.apply_config();
    assert!(
        eventually(|| surface.columns() < normal),
        "following the config again"
    );
}

#[test]
fn a_step_past_the_smallest_size_pins_nothing() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    use_config(&dir, "font-size = 4\n");
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("sleep 5"));
    assert!(eventually(|| surface.columns() > 0), "grid known");
    let tiny = surface.columns();
    // Already the smallest: this step changes nothing, so the terminal keeps following the config.
    surface.adjust_font_size(-1);
    use_config(&dir, "font-size = 20\n");
    surface.apply_config();
    assert!(
        eventually(|| surface.columns() < tiny),
        "the config's new size applies"
    );
}

#[test]
fn a_profile_runs_its_command_in_its_folder_with_its_environment() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().canonicalize().expect("folder");
    use_config(
        &dir,
        &format!(
            "[profile.p]\ncommand = [\"/bin/sh\", \"-c\", \
             \"printf '\\\\033]2;%s %s\\\\007' \\\"$CONCH_T\\\" \\\"$PWD\\\"; sleep 5\"]\n\
             working-directory = \"{}\"\nenv = {{ CONCH_T = \"from-profile\" }}\n",
            folder.display()
        ),
    );
    let command = conch_ffi::config::profile_command("p");
    let surface =
        TerminalSurface::start_with_profile(CAMetalLayer::new(), 800, 480, 2.0, command, "p");
    let expected = format!("from-profile {}", folder.display());
    assert!(
        eventually(|| surface.title() == expected),
        "{:?}",
        surface.title()
    );
}

#[test]
fn a_profile_program_that_fails_to_start_falls_back_to_the_shell_with_a_notice() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    // Executable, so it passes the check, but its interpreter doesn't exist.
    let script = dir.path().join("broken");
    std::fs::write(&script, "#!/nonexistent/interpreter\n").expect("script");
    let mut permissions = std::fs::metadata(&script).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&script, permissions).expect("chmod");
    use_config(
        &dir,
        &format!("[profile.b]\ncommand = \"{}\"\n", script.display()),
    );
    let surface = TerminalSurface::start_profile(CAMetalLayer::new(), 800, 480, 2.0, "b", "");
    assert_eq!(
        surface.start_error(),
        None,
        "the login shell started instead"
    );
    let notice = surface.start_notice();
    assert!(
        notice.contains("broken") && notice.contains("login shell"),
        "{notice}"
    );
    let plain = TerminalSurface::start_profile(CAMetalLayer::new(), 800, 480, 2.0, "", "");
    assert_eq!(plain.start_notice(), "");
}

#[test]
fn a_terminal_can_start_in_a_given_folder_and_reports_where_it_is() {
    let _turn = turn();
    if !has_gpu() {
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let start = dir.path().join("start");
    std::fs::create_dir(&start).expect("folder");
    let start = start.canonicalize().expect("canonical");
    use_config(
        &dir,
        "[profile.s]\ncommand = [\"/bin/sh\", \"-c\", \"sleep 30\"]\n",
    );
    let folder = start.to_str().expect("utf-8");
    let surface = TerminalSurface::start_profile(CAMetalLayer::new(), 800, 480, 2.0, "s", folder);
    assert_eq!(surface.start_error(), None);
    assert!(
        eventually(|| surface.working_directory() == folder),
        "{}",
        surface.working_directory()
    );
    // A folder that exists but can't be entered: the profile's own choice (here: home).
    let locked =
        TerminalSurface::start_profile(CAMetalLayer::new(), 800, 480, 2.0, "s", "/var/root");
    assert_eq!(locked.start_error(), None, "started without it");
    assert_eq!(locked.start_notice(), "");
    // A folder that's gone: the profile's own choice (here: home).
    let gone =
        TerminalSurface::start_profile(CAMetalLayer::new(), 800, 480, 2.0, "s", "/nonexistent/xyz");
    let home = std::env::var("HOME").expect("HOME");
    let home = std::path::Path::new(&home).canonicalize().expect("home");
    assert!(
        eventually(|| gone.working_directory() == home.to_str().expect("utf-8")),
        "{}",
        gone.working_directory()
    );
}
