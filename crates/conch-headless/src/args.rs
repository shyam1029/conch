//! Command-line argument parsing (hand-written: a dozen flags don't need a dependency).

use std::path::PathBuf;
use std::time::Duration;

pub(crate) const USAGE: &str = "\
Usage: conch-headless [OPTIONS]

Runs your shell (or a command) in a Conch terminal session and prints the screen as text.

Without --cmd, starts your shell interactively, waits until its output settles
(the prompt is drawn), prints the screen and exits.
With --cmd, runs the command through your shell, waits for it to exit, prints the
screen and exits with the command's exit code.

Options:
  -c, --cmd <COMMAND>     Run COMMAND with `<shell> -c` instead of an interactive shell
      --shell <PATH>      Shell to use [default: $SHELL, or /bin/zsh]
      --cols <N>          Terminal width in cells [default: 80]
      --rows <N>          Terminal height in cells [default: 24]
      --settle-ms <MS>    Interactive mode: quiet time that counts as settled [default: 300]
      --timeout-ms <MS>   Give up after this long; exit code 124 [default: 10000]
      --png <PATH>        Also draw the final screen (Metal, CoreText) into a PNG file
      --font <NAME>       Screenshot font family [default: Menlo]
      --font-size <PT>    Screenshot font size in points [default: 13]
      --scale <N>         Screenshot pixels per point, 1 to 4 [default: 2]
  -h, --help              Print this help
  -V, --version           Print version information";

/// Everything `conch-headless` needs to run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Options {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) command: Option<String>,
    pub(crate) shell: PathBuf,
    pub(crate) settle: Duration,
    pub(crate) timeout: Duration,
    /// Where to write a screenshot, if anywhere.
    pub(crate) png: Option<PathBuf>,
    pub(crate) font: String,
    pub(crate) font_size: f64,
    pub(crate) scale: f64,
}

/// What the command line asked for.
#[derive(Debug, PartialEq)]
pub(crate) enum Parsed {
    Run(Options),
    Help,
    Version,
}

/// Parses the arguments (without the program name). `default_shell` is the value of `$SHELL`.
pub(crate) fn parse<I>(args: I, default_shell: Option<String>) -> Result<Parsed, String>
where
    I: IntoIterator<Item = String>,
{
    let mut options = Options {
        cols: 80,
        rows: 24,
        command: None,
        shell: PathBuf::from(default_shell.unwrap_or_else(|| "/bin/zsh".to_owned())),
        settle: Duration::from_millis(300),
        timeout: Duration::from_millis(10_000),
        png: None,
        font: "Menlo".to_owned(),
        font_size: 13.0,
        scale: 2.0,
    };

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        // Accept both `--cols 80` and `--cols=80`.
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg, None),
        };
        let mut value = || {
            inline_value
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{flag} needs a value"))
        };

        match flag.as_str() {
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version),
            "-c" | "--cmd" => options.command = Some(value()?),
            "--shell" => options.shell = PathBuf::from(value()?),
            "--cols" => options.cols = parse_size(&flag, &value()?)?,
            "--rows" => options.rows = parse_size(&flag, &value()?)?,
            "--settle-ms" => options.settle = parse_millis(&flag, &value()?)?,
            "--timeout-ms" => options.timeout = parse_millis(&flag, &value()?)?,
            "--png" => options.png = Some(PathBuf::from(value()?)),
            "--font" => options.font = value()?,
            "--font-size" => options.font_size = parse_number(&flag, &value()?, 1.0, 200.0)?,
            "--scale" => options.scale = parse_number(&flag, &value()?, 1.0, 4.0)?,
            other => return Err(format!("unknown option {other}")),
        }
    }
    Ok(Parsed::Run(options))
}

fn parse_size(flag: &str, value: &str) -> Result<u16, String> {
    match value.parse::<u16>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!(
            "invalid value for {flag}: {value:?} (expected 1-65535)"
        )),
    }
}

fn parse_number(flag: &str, value: &str, min: f64, max: f64) -> Result<f64, String> {
    match value.parse::<f64>() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(format!(
            "invalid value for {flag}: {value:?} (expected {min} to {max})"
        )),
    }
}

fn parse_millis(flag: &str, value: &str) -> Result<Duration, String> {
    value
        .parse::<u64>()
        .map(Duration::from_millis)
        .map_err(|_| format!("invalid value for {flag}: {value:?} (expected milliseconds)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Parsed, String> {
        parse(
            args.iter().map(|&a| a.to_owned()),
            Some("/bin/zsh".to_owned()),
        )
    }

    fn options(args: &[&str]) -> Options {
        match run(args) {
            Ok(Parsed::Run(options)) => options,
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn defaults() {
        let o = options(&[]);
        assert_eq!((o.cols, o.rows), (80, 24));
        assert_eq!(o.command, None);
        assert_eq!(o.shell, PathBuf::from("/bin/zsh"));
        assert_eq!(o.settle, Duration::from_millis(300));
        assert_eq!(o.timeout, Duration::from_secs(10));
    }

    #[test]
    fn screenshot_options() {
        let o = options(&[]);
        assert_eq!(o.png, None);
        assert_eq!(o.font, "Menlo");
        assert!((o.font_size - 13.0).abs() < f64::EPSILON);
        assert!((o.scale - 2.0).abs() < f64::EPSILON);
        let o = options(&[
            "--png",
            "out.png",
            "--font",
            "Monaco",
            "--font-size=14.5",
            "--scale",
            "1",
        ]);
        assert_eq!(o.png, Some(PathBuf::from("out.png")));
        assert_eq!(o.font, "Monaco");
        assert!((o.font_size - 14.5).abs() < f64::EPSILON);
        assert!((o.scale - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn bad_screenshot_numbers_are_rejected() {
        for args in [
            ["--font-size", "0"],
            ["--font-size", "abc"],
            ["--font-size", "1000"],
            ["--scale", "-2"],
            ["--scale", "NaN"],
            ["--scale", "9"],
        ] {
            assert!(run(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn shell_falls_back_to_zsh_without_dollar_shell() {
        match parse(Vec::new(), None) {
            Ok(Parsed::Run(o)) => assert_eq!(o.shell, PathBuf::from("/bin/zsh")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn all_options_with_separate_values() {
        let o = options(&[
            "--cols",
            "100",
            "--rows",
            "30",
            "-c",
            "ls -la",
            "--shell",
            "/bin/bash",
            "--settle-ms",
            "50",
            "--timeout-ms",
            "2000",
        ]);
        assert_eq!((o.cols, o.rows), (100, 30));
        assert_eq!(o.command.as_deref(), Some("ls -la"));
        assert_eq!(o.shell, PathBuf::from("/bin/bash"));
        assert_eq!(o.settle, Duration::from_millis(50));
        assert_eq!(o.timeout, Duration::from_secs(2));
    }

    #[test]
    fn equals_form_works() {
        let o = options(&["--cols=120", "--cmd=echo a=b"]);
        assert_eq!(o.cols, 120);
        // Only the first `=` splits; the command keeps its own.
        assert_eq!(o.command.as_deref(), Some("echo a=b"));
    }

    #[test]
    fn help_and_version() {
        assert_eq!(run(&["--help"]), Ok(Parsed::Help));
        assert_eq!(run(&["-h"]), Ok(Parsed::Help));
        assert_eq!(run(&["-V"]), Ok(Parsed::Version));
        assert_eq!(run(&["--cols", "90", "--version"]), Ok(Parsed::Version));
    }

    #[test]
    fn errors_are_reported() {
        assert_eq!(run(&["--bogus"]), Err("unknown option --bogus".to_owned()));
        assert_eq!(run(&["--cols"]), Err("--cols needs a value".to_owned()));
        assert!(
            run(&["--cols", "0"])
                .unwrap_err()
                .contains("invalid value for --cols")
        );
        assert!(
            run(&["--rows", "abc"])
                .unwrap_err()
                .contains("invalid value for --rows")
        );
        assert!(run(&["--cols", "70000"]).unwrap_err().contains("1-65535"));
        assert!(
            run(&["--timeout-ms", "-5"])
                .unwrap_err()
                .contains("milliseconds")
        );
    }
}
