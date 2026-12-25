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
    let surface = unsafe { TerminalSurface::from_layer_pointer(0, 800, 480, 2.0) };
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
    assert!(error.starts_with("can't start the shell"), "{error}");
}

#[test]
fn a_failed_surface_ignores_calls() {
    // SAFETY: 0 is explicitly allowed (no pointer is dereferenced).
    let mut surface = unsafe { TerminalSurface::from_layer_pointer(0, 800, 480, 2.0) };
    surface.resize(0, 0, f64::NAN);
    surface.set_visible(false);
    surface.set_focused(true);
    assert_eq!(surface.poll_exit_code(), None);
    assert_eq!((surface.columns(), surface.rows()), (0, 0));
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
