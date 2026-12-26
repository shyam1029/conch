//! End-to-end tests: run the real `conch-headless` binary and check what it prints.

use std::path::Path;
use std::process::{Command, Output};

/// Runs the built binary with `args` and returns its output.
fn headless(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_conch-headless"))
        .args(args)
        .output()
        .expect("run conch-headless")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn command_output_is_printed() {
    let output = headless(&["--shell", "/bin/sh", "--cmd", "echo hello; echo world"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "hello\nworld\n");
}

#[test]
fn exit_code_is_passed_through() {
    let output = headless(&["--shell", "/bin/sh", "--cmd", "echo bye; exit 5"]);
    assert_eq!(output.status.code(), Some(5));
    assert_eq!(stdout(&output), "bye\n");
}

#[test]
fn colours_are_interpreted_not_printed() {
    let output = headless(&[
        "--shell",
        "/bin/sh",
        "--cmd",
        r"printf '\033[1;31mred\033[0m'",
    ]);
    assert_eq!(stdout(&output), "red\n");
}

#[test]
fn cols_controls_wrapping() {
    let output = headless(&[
        "--shell",
        "/bin/sh",
        "--cols",
        "10",
        "--cmd",
        "printf 0123456789abc",
    ]);
    assert_eq!(stdout(&output), "0123456789\nabc\n");
}

#[test]
fn rows_controls_what_is_visible() {
    // After `seq`'s last newline the cursor is on an empty third row, so 9 and 10 remain.
    let output = headless(&["--shell", "/bin/sh", "--rows", "3", "--cmd", "seq 1 10"]);
    assert_eq!(stdout(&output), "9\n10\n");
}

#[test]
fn the_program_sees_the_terminal_settings() {
    let output = headless(&[
        "--shell",
        "/bin/sh",
        "--cols",
        "100",
        "--rows",
        "30",
        "--cmd",
        r#"echo "$TERM $TERM_PROGRAM"; stty size"#,
    ]);
    assert_eq!(stdout(&output), "xterm-256color Conch\n30 100\n");
}

#[test]
fn interactive_shell_prompt_is_printed() {
    // No --cmd: an interactive `sh -l` starts, prints its prompt, the output settles.
    let output = headless(&["--shell", "/bin/sh"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.trim_end().ends_with('$'), "no sh prompt in {text:?}");
}

#[test]
fn interactive_fish_draws_its_prompt() {
    // fish asks the terminal several questions at startup and won't draw its prompt until the
    // device-attributes query (ESC[c) is answered. Skipped where fish isn't installed (CI).
    let fish = "/opt/homebrew/bin/fish";
    if !Path::new(fish).exists() {
        eprintln!("skipping: {fish} not installed");
        return;
    }
    let output = headless(&["--shell", fish]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(!text.trim().is_empty(), "fish drew nothing: {text:?}");
}

#[test]
fn timeout_gives_exit_code_124() {
    let output = headless(&[
        "--shell",
        "/bin/sh",
        "--timeout-ms",
        "300",
        "--cmd",
        "echo started; sleep 10",
    ]);
    assert_eq!(output.status.code(), Some(124));
    assert_eq!(stdout(&output), "started\n");
    assert!(stderr(&output).contains("timed out"), "{}", stderr(&output));
}

#[test]
fn every_installed_shell_runs_commands() {
    // CI's macOS image has zsh and bash 3.2; fish and bash 5 are checked when installed.
    let shells = [
        "/bin/zsh",
        "/bin/bash",
        "/opt/homebrew/bin/bash",
        "/opt/homebrew/bin/fish",
    ];
    let mut tested = 0;
    for shell in shells.iter().filter(|s| Path::new(s).exists()) {
        let output = headless(&["--shell", shell, "--cmd", "echo shell-ok"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{shell}: {}",
            stderr(&output)
        );
        assert_eq!(stdout(&output), "shell-ok\n", "{shell}");
        tested += 1;
    }
    assert!(tested >= 2, "expected at least zsh and bash");
}

#[test]
fn missing_shell_is_reported() {
    let output = headless(&["--shell", "/nonexistent/shell", "--cmd", "true"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("can't start /nonexistent/shell"));
}

#[test]
fn bad_arguments_give_usage_and_exit_code_2() {
    let output = headless(&["--cols", "zero"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("invalid value for --cols"));
    assert!(stderr(&output).contains("Usage:"));
}

#[test]
fn help_and_version() {
    let help = headless(&["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(stdout(&help).starts_with("Usage: conch-headless"));

    let version = headless(&["--version"]);
    assert_eq!(
        stdout(&version),
        format!(
            "conch-headless {} (libghostty-vt 1.1.0)\n",
            env!("CARGO_PKG_VERSION")
        )
    );
}

/// `--png` draws the final screen with the real renderer (render thread, CoreText, Metal) and
/// writes it as a PNG, as well as printing the text.
#[test]
fn png_screenshot_is_written() {
    let path = std::env::temp_dir().join(format!("conch-headless-{}.png", std::process::id()));
    let path_arg = path.to_str().expect("utf-8 temp path");
    let output = headless(&[
        "--shell",
        "/bin/sh",
        "--cols",
        "20",
        "--rows",
        "4",
        "--cmd",
        "printf hello",
        "--png",
        path_arg,
    ]);
    if stderr(&output).contains("no Metal device")
        && std::env::var_os("CONCH_REQUIRE_METAL").is_none()
    {
        eprintln!("no Metal device: screenshot test skipped");
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(stdout(&output), "hello\n");
    let image = conch_render::Image::load_png(&path).expect("PNG written");
    let _ = std::fs::remove_file(&path);
    // Whole cells: 20 x 4 of them (Menlo 13 pt at 2x is 16 x 31 px).
    assert_eq!((image.width % 20, image.height % 4), (0, 0));
    assert!(
        image.width >= 20 * 8 && image.height >= 4 * 16,
        "{}x{}",
        image.width,
        image.height
    );
    let bright = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
        .count();
    assert!(bright > 20, "the text is drawn ({bright} bright pixels)");
}

#[test]
fn png_to_an_unwritable_path_fails() {
    let output = headless(&[
        "--shell",
        "/bin/sh",
        "--cmd",
        "true",
        "--png",
        "/nonexistent-dir/x.png",
    ]);
    if stderr(&output).contains("no Metal device")
        && std::env::var_os("CONCH_REQUIRE_METAL").is_none()
    {
        return;
    }
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("can't write"),
        "{}",
        stderr(&output)
    );
}
