//! Running a session and printing its screen.

use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitCode, ExitStatus};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Instant;

use conch_core::{Event, Session};
use conch_vt::GridSize;

use crate::args::Options;
use crate::screenshot;

/// Exit code when the timeout is reached, as used by the standard `timeout` command.
const TIMED_OUT: u8 = 124;

/// How waiting for the session ended.
enum Outcome {
    /// The program exited.
    Exited(ExitStatus),
    /// Interactive mode: output went quiet for the settle time.
    Settled,
    /// The timeout was reached first.
    TimedOut,
}

/// Runs the session described by `options`, prints its screen and returns the exit code.
pub(crate) fn run(options: &Options) -> ExitCode {
    let size = GridSize {
        cols: options.cols,
        rows: options.rows,
    };
    // With --png, a render thread draws the screen offscreen as the session runs.
    let prepared = match &options.png {
        Some(_) => match screenshot::prepare(options, size) {
            Ok(prepared) => Some(prepared),
            Err(message) => {
                eprintln!("conch-headless: {message}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    let started = match prepared {
        Some(prepared) => {
            Session::spawn_with_renderer(shell_command(options), size, prepared.frame_sink())
                .map(|(session, give_back)| (session, Some((prepared, give_back))))
        }
        None => Session::spawn(shell_command(options), size).map(|session| (session, None)),
    };
    let (session, renderer) = match started {
        Ok(started) => started,
        Err(err) => {
            eprintln!(
                "conch-headless: can't start {}: {err}",
                options.shell.display()
            );
            return ExitCode::FAILURE;
        }
    };

    let renderer = match renderer.map(|(prepared, give_back)| prepared.start(give_back)) {
        Some(Ok(running)) => Some(running),
        Some(Err(message)) => {
            eprintln!("conch-headless: {message}");
            return ExitCode::FAILURE;
        }
        None => None,
    };

    let outcome = wait(&session, options);

    match session.screen_text() {
        Ok(text) => println!("{text}"),
        Err(err) => {
            eprintln!("conch-headless: can't read the screen: {err}");
            return ExitCode::FAILURE;
        }
    }

    // A failed screenshot is an error, but doesn't hide the program's own failure or a timeout.
    let screenshot_failed = match (renderer, &options.png) {
        (Some(running), Some(path)) => running
            .save(path)
            .inspect_err(|message| eprintln!("conch-headless: {message}"))
            .is_err(),
        _ => false,
    };
    let succeeded = matches!(outcome, Outcome::Settled)
        || matches!(&outcome, Outcome::Exited(status) if status.success());
    if screenshot_failed && succeeded {
        return ExitCode::FAILURE;
    }

    match outcome {
        Outcome::Exited(status) => exit_code(status),
        Outcome::Settled => ExitCode::SUCCESS,
        Outcome::TimedOut => {
            eprintln!(
                "conch-headless: timed out after {} ms",
                options.timeout.as_millis()
            );
            ExitCode::from(TIMED_OUT)
        }
    }
    // Dropping `session` here stops the shell if it's still running (interactive mode).
}

/// The shell invocation: `<shell> -c <command>`, or an interactive login shell (`<shell> -l`).
fn shell_command(options: &Options) -> Command {
    let mut command = Command::new(&options.shell);
    match &options.command {
        Some(script) => command.args(["-c", script]),
        None => command.arg("-l"),
    };
    command
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "Conch")
        .env("TERM_PROGRAM_VERSION", conch_core::VERSION);
    command
}

/// Waits until the program exits, or (interactive mode only) until its output has been quiet for
/// the settle time after printing something, or until the timeout.
fn wait(session: &Session, options: &Options) -> Outcome {
    let interactive = options.command.is_none();
    let deadline = Instant::now() + options.timeout;
    let mut seen_output = false;

    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Outcome::TimedOut;
        }
        let wait_for = if interactive {
            left.min(options.settle)
        } else {
            left
        };

        match session.events().recv_timeout(wait_for) {
            Ok(Event::Output) => seen_output = true,
            Ok(Event::Exited(status)) => return Outcome::Exited(status),
            Ok(Event::Error(err)) => eprintln!("conch-headless: {err}"),
            // `Event` may gain variants later; nothing to do for unknown ones here.
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {
                // A full settle period passed without output. Only counts once the shell has
                // printed something, so a slow-starting shell isn't cut off before its prompt.
                if interactive && seen_output && wait_for == options.settle {
                    return Outcome::Settled;
                }
            }
            // The session's IO thread is gone; nothing more will happen.
            Err(RecvTimeoutError::Disconnected) => return Outcome::TimedOut,
        }
    }
}

/// The process exit code for a finished program: its own code, or 128 + signal number if it was
/// killed by a signal (the shell convention).
fn exit_code(status: ExitStatus) -> ExitCode {
    if let Some(code) = status.code() {
        ExitCode::from(u8::try_from(code).unwrap_or(1))
    } else if let Some(signal) = status.signal() {
        ExitCode::from(128_u8.saturating_add(u8::try_from(signal).unwrap_or(0)))
    } else {
        ExitCode::FAILURE
    }
}
