//! The terminal surface the Swift view drives, on an offscreen `CAMetalLayer` (no window needed).

use std::process::Command;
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

#[test]
fn a_surface_runs_a_program_presents_frames_and_reports_its_exit() {
    if !has_gpu() {
        return;
    }
    let layer = CAMetalLayer::new();
    let mut surface =
        TerminalSurface::start_with(layer, 800, 480, 2.0, sh("echo hello; sleep 1; exit 3"));
    assert_eq!(surface.start_error(), None);
    assert!(
        eventually(|| surface.frames_presented() > 0),
        "a frame was presented"
    );
    assert!(surface.is_rendering());
    assert!(eventually(|| surface.columns() > 0), "grid size reported");
    assert_eq!(surface.poll_exit_code(), None, "still running");
    let (cols, rows) = (surface.columns(), surface.rows());
    assert!(cols > 10 && rows > 5, "grid {cols}x{rows}");

    surface.resize(400, 480, 2.0);
    assert!(
        eventually(|| surface.columns() < cols),
        "narrower after a resize"
    );
    surface.set_focused(false);
    surface.set_visible(false);
    surface.set_visible(true);

    assert!(
        eventually(|| surface.poll_exit_code() == Some(3)),
        "exit code reported"
    );
    assert_eq!(surface.poll_exit_code(), Some(3), "and kept");
}

#[test]
fn a_missing_layer_is_reported_not_dereferenced() {
    // SAFETY: 0 is explicitly allowed (no pointer is dereferenced).
    let surface = unsafe { TerminalSurface::from_layer_pointer(0, 800, 480, 2.0, "", "") };
    let error = surface.start_error().expect("an error");
    assert!(error.contains("layer"), "{error}");
    assert_eq!(surface.frames_presented(), 0);
    assert!(!surface.is_rendering());
}

#[test]
fn a_program_that_cannot_start_is_reported() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        Command::new("/nonexistent/conch-test-shell"),
    );
    let error = surface.start_error().expect("an error");
    assert!(
        error.starts_with("can't start /nonexistent/conch-test-shell"),
        "the program is named: {error}"
    );
}

#[test]
fn a_failed_surface_ignores_calls() {
    // SAFETY: 0 is explicitly allowed (no pointer is dereferenced).
    let mut surface = unsafe { TerminalSurface::from_layer_pointer(0, 800, 480, 2.0, "", "") };
    surface.resize(0, 0, f64::NAN);
    surface.set_visible(false);
    surface.set_focused(true);
    assert_eq!(surface.poll_exit_code(), None);
    assert_eq!((surface.columns(), surface.rows()), (0, 0));
    surface.select_all();
    surface.autoscroll(10.0, -50.0, 0);
    surface.scroll_sideways(4.0, false, false, true, 0, 9.0, 9.0);
    assert!(!surface.mouse_tracking());
    assert_eq!(surface.kitty_keyboard_flags(), 0);
}

#[test]
fn a_program_killed_by_a_signal_reports_128_plus_the_signal() {
    if !has_gpu() {
        return;
    }
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("kill -9 $$"));
    assert!(
        eventually(|| surface.poll_exit_code() == Some(137)),
        "SIGKILL is 9: 128 + 9"
    );
}

#[test]
fn dropping_a_running_surface_is_quick() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("sleep 100"));
    assert!(eventually(|| surface.frames_presented() > 0));
    let started = Instant::now();
    drop(surface);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}",
        started.elapsed()
    );
}

/// macOS virtual key codes (Carbon `kVK_*`).
const KEY_H: u16 = 0x04;
const KEY_I: u16 = 0x22;
const KEY_RETURN: u16 = 0x24;
const PRESS: u8 = 0;

/// Waits until the program's screen contains `text`.
fn screen_shows(surface: &TerminalSurface, text: &str) -> bool {
    eventually(|| {
        surface
            .screen_text()
            .is_some_and(|screen| screen.contains(text))
    })
}

#[test]
fn typed_keys_reach_the_program() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("read line; echo \"got:$line\"; sleep 5"),
    );
    surface.key_event(PRESS, KEY_H, 0, "h".to_owned(), u32::from('h'), false);
    surface.key_event(PRESS, KEY_I, 0, "i".to_owned(), u32::from('i'), false);
    // Return's text is "\r", a control character: the encoder produces it from the key.
    surface.key_event(PRESS, KEY_RETURN, 0, "\r".to_owned(), 0, false);
    assert!(
        screen_shows(&surface, "got:hi"),
        "{:?}",
        surface.screen_text()
    );
}

#[test]
fn committed_input_method_text_reaches_the_program() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("read line; echo \"got:$line\"; sleep 5"),
    );
    surface.set_preedit("\u{306b}".to_owned()); // composing に…
    surface.set_preedit(String::new()); // …committed:
    surface.insert_text("\u{65e5}\u{672c}".to_owned()); // 日本
    surface.key_event(PRESS, KEY_RETURN, 0, "\r".to_owned(), 0, false);
    assert!(
        screen_shows(&surface, "got:\u{65e5}\u{672c}"),
        "{:?}",
        surface.screen_text()
    );
}

#[test]
fn the_cursor_rect_is_reported_in_pixels() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("printf abc; sleep 5"),
    );
    assert!(screen_shows(&surface, "abc"));
    assert!(
        eventually(|| surface.cursor_rect().x > 0.0),
        "moved past abc"
    );
    let rect = surface.cursor_rect();
    assert!(
        rect.width > 0.0 && rect.height > rect.width,
        "{} x {}",
        rect.width,
        rect.height
    );
}

const KEY_LEFT: u16 = 0x7B;
/// `NSEvent.ModifierFlags.option`.
const OPTION: u64 = 1 << 19;

#[test]
fn option_arrow_keeps_its_modifier() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("stty raw -echo; dd bs=1 count=6 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"),
    );
    assert!(eventually(|| surface.frames_presented() > 0));
    std::thread::sleep(Duration::from_millis(300)); // stty has run
    // Arrow keys report a private-use character as their text: it isn't typed text, so Option
    // isn't "used up" by the layout and reaches the program (word-jump in shells).
    surface.key_event(
        PRESS,
        KEY_LEFT,
        OPTION,
        "\u{F702}".to_owned(),
        0xF702,
        false,
    );
    assert!(
        screen_shows(&surface, "1b 5b 31 3b 33 44"),
        "{:?}",
        surface.screen_text()
    );
}

#[test]
fn inserted_text_cannot_carry_control_characters() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("read line; echo \"got:[$line]\"; sleep 5"),
    );
    // ESC, CSI (C1) and other controls are dropped; a newline becomes Return.
    surface.insert_text("a\u{1b}[31m\u{9b}b\u{7}\n".to_owned());
    assert!(
        screen_shows(&surface, "got:[a[31mb]"),
        "{:?}",
        surface.screen_text()
    );
}

/// A program that turns on SGR mouse reporting and prints the hex of the first `n` bytes it
/// receives.
fn mouse_program(n: u32) -> Command {
    sh(&format!(
        "printf '\\033[?1000h\\033[?1006h'; stty raw -echo; printf READY; \
         dd bs=1 count={n} 2>/dev/null | od -An -tx1 | tr -s ' '; sleep 5"
    ))
}

#[test]
fn clicks_and_the_wheel_reach_a_program_tracking_the_mouse() {
    if !has_gpu() {
        return;
    }
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, mouse_program(19));
    assert!(eventually(|| surface.columns() > 0), "geometry known");
    assert!(screen_shows(&surface, "READY"), "modes set, stty done");
    // Just inside the padding (8 px at 2x): the first cell.
    surface.mouse_event(0, 1, 0, 9.0, 9.0);
    // One wheel notch towards older output: three wheel-up events (only the first is read).
    surface.scroll(1.0, false, false, false, 0, 9.0, 9.0);
    // ESC [ < 0 ; 1 ; 1 M  then  ESC [ < 6 4 ; 1 ; 1 M. Compared without whitespace: `od` and
    // the terminal's own line wrapping split the hex dump in places that don't matter.
    let expected = "1b5b3c303b313b314d1b5b3c36343b313b314d";
    let compact = || {
        surface
            .screen_text()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<String>()
    };
    assert!(
        eventually(|| compact().contains(expected)),
        "{:?}",
        surface.screen_text()
    );
}

#[test]
fn a_multi_line_paste_asks_first_then_pastes() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("printf READY; read line; echo \"got:[$line]\"; sleep 5"),
    );
    assert!(screen_shows(&surface, "READY"));
    // 1: needs confirmation (two lines into a program without bracketed paste).
    assert_eq!(surface.paste("echo a\necho b".to_owned(), false), 1);
    // 0: pasted.
    assert_eq!(surface.paste("echo a\necho b".to_owned(), true), 0);
    assert!(
        screen_shows(&surface, "got:[echo a]"),
        "{:?}",
        surface.screen_text()
    );
    // 2: nothing to paste.
    assert_eq!(surface.paste(String::new(), false), 2);
}

#[test]
fn a_triple_click_selects_the_line_for_copying() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("printf 'hello world'; sleep 5"),
    );
    assert!(screen_shows(&surface, "hello world"));
    assert_eq!(surface.selection_text(), None);
    // Three quick clicks on the first row (inside the padding-adjusted first cell row).
    for _ in 0..3 {
        surface.mouse_event(0, 1, 0, 20.0, 20.0);
        surface.mouse_event(1, 1, 0, 20.0, 20.0);
    }
    assert!(
        eventually(|| surface.selection_text().as_deref() == Some("hello world")),
        "{:?}",
        surface.selection_text()
    );
}

#[test]
fn the_text_size_changes_per_terminal_and_resets() {
    if !has_gpu() {
        return;
    }
    let mut surface =
        TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, sh("sleep 5"));
    assert!(eventually(|| surface.columns() > 0), "grid known");
    let normal = surface.columns();
    surface.adjust_font_size(6);
    assert!(
        eventually(|| surface.columns() < normal),
        "bigger text, fewer columns"
    );
    surface.adjust_font_size(-6);
    surface.adjust_font_size(-2);
    assert!(
        eventually(|| surface.columns() > normal),
        "smaller text, more columns"
    );
    surface.reset_font_size();
    assert!(
        eventually(|| surface.columns() == normal),
        "back to the config's size"
    );
}

#[test]
fn a_surface_reports_its_title_and_foreground_program() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("printf '\\033]2;my title\\007'; set -m; sleep 5"),
    );
    assert!(
        eventually(|| surface.title() == "my title"),
        "{:?}",
        surface.title()
    );
    assert!(eventually(|| surface.foreground_program() == "sleep"));
}

#[test]
fn a_surface_finds_text() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh("printf 'abc\\nxyz abc\\nREADY'; sleep 5"),
    );
    assert!(eventually(|| surface.columns() > 0), "started");
    surface.find("abc".to_owned(), false);
    assert!(
        eventually(|| surface.search_total() == 2),
        "{}",
        surface.search_total()
    );
    assert_eq!(surface.search_selected(), -1, "nothing selected yet");
    surface.find_next();
    assert!(eventually(|| surface.search_selected() == 0));
    surface.find("a.c$".to_owned(), true);
    assert!(eventually(|| surface.search_total() == 2));
    let mut marks = None;
    assert!(eventually(|| {
        marks = surface
            .search_marks(0)
            .filter(|marks| marks.rows() == [0, 1]);
        marks.is_some()
    }));
    let marks = marks.expect("marks");
    assert!(surface.search_marks(marks.generation()).is_none(), "seen");
    assert_eq!(marks.total(), surface.scroll_position().total);
    surface.find("(".to_owned(), true);
    assert!(eventually(|| surface.is_search_invalid()));
    surface.end_find();
    assert!(eventually(|| surface.search_total() == 0));
}

#[test]
fn commands_are_copied_selected_and_found_under_the_pointer() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(
        CAMetalLayer::new(),
        800,
        480,
        2.0,
        sh(
            "printf '\\033]133;A\\007$ \\033]133;B\\007ls\\r\\n\\033]133;C\\007file\\r\\n'; sleep 5",
        ),
    );
    assert!(screen_shows(&surface, "file"));
    assert!(eventually(|| surface.has_commands()));
    // 0 is the last command.
    assert_eq!(surface.command_text(0).as_deref(), Some("ls"));
    assert_eq!(surface.output_text(0).as_deref(), Some("file"));
    let command = surface.command_at(20.0, 20.0);
    assert_ne!(command, 0);
    assert_eq!(surface.command_text(command).as_deref(), Some("ls"));
    assert_eq!(surface.command_at(20.0, 460.0), command, "still running");
    surface.select_output();
    assert!(eventually(
        || surface.selection_text().as_deref() == Some("file")
    ));
    surface.jump_to_prompt(-1);
}

#[test]
fn links_and_clipboard_requests_reach_the_app() {
    if !has_gpu() {
        return;
    }
    let layer = CAMetalLayer::new();
    let surface = TerminalSurface::start_with(
        layer,
        800,
        480,
        2.0,
        sh(
            "stty raw -echo; printf 'http://a.example/x\\033]52;c;aGVsbG8=\\007'; sleep 0.5; \
            printf '\\033]52;c;?\\007'; dd bs=1 count=16 >/dev/null 2>&1; \
            printf '\\033]52;c;Ynll\\007'; sleep 5",
        ),
    );
    surface.resize(800, 480, 2.0);
    // Just inside the first cell (8 pixels of padding).
    let mut link = None;
    assert!(eventually(|| {
        link = surface.hover_link(12.0, 12.0);
        link.is_some()
    }));
    assert_eq!(link.as_deref(), Some("http://a.example/x"));
    let target = surface.link_at(12.0, 12.0).expect("a link");
    assert_eq!(target.url(), "http://a.example/x");
    assert_eq!(target.shown(), None, "written as text");
    assert!(surface.link_at(12.0, 400.0).is_none());
    surface.clear_link();
    let mut written = None;
    let mut write = || {
        written = surface.take_clipboard_write();
        written.clone()
    };
    assert!(eventually(|| write().is_some()));
    assert_eq!(written.as_deref(), Some("hello"));

    let mut request = None;
    assert!(eventually(|| {
        request = surface.clipboard_request();
        request.is_some()
    }));
    let request = request.expect("a request");
    assert!(request.ask() && request.program().is_empty() && !request.can_remember());
    surface.allow_clipboard_read(request.id(), "secret".to_owned(), false);
    // The program read the answer and went on.
    assert!(eventually(
        || surface.take_clipboard_write().as_deref() == Some("bye")
    ));
}

#[test]
fn a_bound_keys_text_reaches_the_program_byte_for_byte() {
    if !has_gpu() {
        return;
    }
    let surface = TerminalSurface::start_with(CAMetalLayer::new(), 800, 480, 2.0, mouse_program(3));
    assert!(
        screen_shows(&surface, "READY"),
        "{:?}",
        surface.screen_text()
    );
    // Unlike inserted text, a binding's control characters are the point.
    surface.send_text("\u{1b}b\u{15}".to_owned());
    assert!(
        screen_shows(&surface, "1b 62 15"),
        "{:?}",
        surface.screen_text()
    );
}
