//! The command that starts the user's login shell, the way Terminal.app does: the shell from
//! `$SHELL`, started as a login shell (`argv[0]` is `-zsh`), in the home folder, with the
//! environment terminal programs expect, and without variables that only made sense for the app
//! itself (Xcode's debugging variables, a parent terminal's settings).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The shell used when `$SHELL` is missing or isn't an executable file (macOS's default).
const FALLBACK_SHELL: &str = "/bin/zsh";

/// `LANG` for programs started without one (apps opened from Finder get no `LANG`), so they use
/// UTF-8.
const FALLBACK_LANG: &str = "en_US.UTF-8";

/// Variables removed from the shell's environment: they describe the app's own launch (Xcode,
/// launchd) or the terminal the app was started from, and would mislead programs in the shell.
const REMOVED: &[&str] = &[
    // Xcode debug runs.
    "OS_ACTIVITY_DT_MODE",
    "NSUnbufferedIO",
    "NSZombieEnabled",
    "CFFIXED_USER_HOME",
    "METAL_DEVICE_WRAPPER_TYPE",
    "METAL_DEBUG_ERROR_MODE",
    // The app's launch context.
    "XPC_SERVICE_NAME",
    "XPC_FLAGS",
    "LaunchInstanceID",
    // Set by the terminal the app was started from (Conch sets its own).
    "TERM_SESSION_ID",
    "TERMINFO",
    "TERMINFO_DIRS",
    "VTE_VERSION",
    crate::shell_integration::DIR_VAR,
    "WT_SESSION",
    "COLUMNS",
    "LINES",
    "PWD",
    "OLDPWD",
];

/// Prefixes of removed variables (see [`REMOVED`]). `DYLD_` variables (from Xcode) would change
/// how every program in the shell loads libraries.
const REMOVED_PREFIXES: &[&str] = &[
    "DYLD_",
    "__XCODE",
    "__XPC_",
    "MTL_",
    "MallocStackLogging",
    "ITERM_",
    "KITTY_",
];

/// The user's login shell, using this process's environment.
pub fn login_shell() -> Command {
    login_shell_with(std::env::vars_os())
}

/// [`login_shell`] with the environment given as `vars` (for tests). The command still inherits
/// this process's real environment; `vars` decides what's changed and removed.
pub fn login_shell_with(vars: impl IntoIterator<Item = (OsString, OsString)>) -> Command {
    let env: HashMap<OsString, OsString> = vars.into_iter().collect();
    let get = |name: &str| env.get(OsStr::new(name)).filter(|v| !v.is_empty());

    let shell = get("SHELL")
        .map(PathBuf::from)
        .filter(|path| is_executable_file(path))
        .unwrap_or_else(|| PathBuf::from(FALLBACK_SHELL));
    let home = get("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"));

    let mut command = Command::new(&shell);
    // A leading dash in argv[0] is the traditional way to ask for a login shell; every shell
    // understands it (unlike `-l`, which some don't accept).
    command.arg0(login_name(&shell));
    // The shell actually started, even if `$SHELL` was unusable.
    command.env("SHELL", &shell);
    prepare(&mut command, &env, home);
    command
}

/// Runs `words` (a program and its arguments, such as a profile's `command`) the way the login
/// shell runs: in the home folder, with the same terminal environment. `None` if `words` is
/// empty. `vars` as in [`login_shell_with`].
pub fn program_with(
    words: &[String],
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Option<Command> {
    let (program, args) = words.split_first()?;
    let env: HashMap<OsString, OsString> = vars.into_iter().collect();
    let home = env
        .get(OsStr::new("HOME"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"));
    let mut command = Command::new(program);
    command.args(args);
    prepare(&mut command, &env, home);
    Some(command)
}

/// The terminal environment every program Conch starts gets: the home folder, the terminal's
/// variables, a UTF-8 locale if none is chosen, and other terminals' variables removed.
fn prepare(command: &mut Command, env: &HashMap<OsString, OsString>, home: PathBuf) {
    let get = |name: &str| env.get(OsStr::new(name)).filter(|v| !v.is_empty());
    for name in env.keys().filter(|name| is_removed(name)) {
        command.env_remove(name);
    }
    command
        .current_dir(home)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "Conch")
        .env("TERM_PROGRAM_VERSION", crate::VERSION);
    // `LC_ALL` overrides `LANG`; when it's set, the user chose their locale explicitly.
    if get("LANG").is_none() && get("LC_ALL").is_none() {
        command.env("LANG", FALLBACK_LANG);
    }
}

fn is_removed(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    REMOVED.contains(&name)
        || REMOVED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// An absolute path to a file someone may execute.
fn is_executable_file(path: &Path) -> bool {
    path.is_absolute()
        && std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `-` followed by the shell's file name: `/bin/zsh` → `-zsh`.
fn login_name(shell: &Path) -> OsString {
    let mut name = OsString::from("-");
    name.push(shell.file_name().unwrap_or(OsStr::new("sh")));
    name
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use conch_vt::GridSize;

    use super::*;
    use crate::Session;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|&(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    /// What the command does with a variable.
    #[derive(Debug, PartialEq, Eq)]
    enum Change {
        Inherited,
        Removed,
        Set(String),
    }

    fn env_change(command: &Command, name: &str) -> Change {
        match command.get_envs().find(|(key, _)| *key == name) {
            None => Change::Inherited,
            Some((_, None)) => Change::Removed,
            Some((_, Some(value))) => Change::Set(value.to_string_lossy().into_owned()),
        }
    }

    fn set_to(command: &Command, name: &str) -> Option<String> {
        match env_change(command, name) {
            Change::Set(value) => Some(value),
            _ => None,
        }
    }

    #[test]
    fn uses_the_shell_and_home_from_the_environment() {
        let command = login_shell_with(vars(&[("SHELL", "/bin/bash"), ("HOME", "/tmp")]));
        assert_eq!(command.get_program(), "/bin/bash");
        assert_eq!(command.get_current_dir(), Some(Path::new("/tmp")));
        assert_eq!(
            command.get_args().count(),
            0,
            "no -l: argv[0] makes it a login shell"
        );
        assert_eq!(set_to(&command, "SHELL").as_deref(), Some("/bin/bash"));
    }

    #[test]
    fn falls_back_to_zsh_and_root_without_usable_values() {
        for env in [
            vars(&[]),
            vars(&[("SHELL", "zsh"), ("HOME", "relative")]),
            vars(&[
                ("SHELL", "/nonexistent/shell"),
                ("HOME", "/nonexistent/home"),
            ]),
            // A file, but not executable; a home that's a file.
            vars(&[("SHELL", "/etc/hosts"), ("HOME", "/etc/hosts")]),
        ] {
            let command = login_shell_with(env);
            assert_eq!(command.get_program(), "/bin/zsh");
            assert_eq!(command.get_current_dir(), Some(Path::new("/")));
            assert_eq!(set_to(&command, "SHELL").as_deref(), Some("/bin/zsh"));
        }
    }

    #[test]
    fn sets_the_terminal_environment() {
        let command = login_shell_with(vars(&[("SHELL", "/bin/zsh")]));
        assert_eq!(set_to(&command, "TERM").as_deref(), Some("xterm-256color"));
        assert_eq!(set_to(&command, "COLORTERM").as_deref(), Some("truecolor"));
        assert_eq!(set_to(&command, "TERM_PROGRAM").as_deref(), Some("Conch"));
        assert_eq!(
            set_to(&command, "TERM_PROGRAM_VERSION").as_deref(),
            Some(crate::VERSION)
        );
    }

    #[test]
    fn another_program_gets_the_same_terminal_environment() {
        let home = std::env::temp_dir();
        let words = ["/bin/echo".to_owned(), "hi".to_owned(), "there".to_owned()];
        let command = program_with(
            &words,
            vars(&[
                ("HOME", home.to_str().expect("utf-8")),
                ("TERM_PROGRAM", "iTerm.app"),
            ]),
        )
        .expect("a program");
        assert_eq!(command.get_program(), "/bin/echo");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["hi", "there"]);
        assert_eq!(command.get_current_dir(), Some(home.as_path()));
        assert_eq!(set_to(&command, "TERM").as_deref(), Some("xterm-256color"));
        assert_eq!(set_to(&command, "TERM_PROGRAM").as_deref(), Some("Conch"));
        assert!(program_with(&[], vars(&[])).is_none(), "no program");
    }

    #[test]
    fn lang_defaults_to_utf8_only_when_no_locale_is_chosen() {
        let missing = login_shell_with(vars(&[]));
        assert_eq!(set_to(&missing, "LANG").as_deref(), Some("en_US.UTF-8"));
        let empty = login_shell_with(vars(&[("LANG", "")]));
        assert_eq!(set_to(&empty, "LANG").as_deref(), Some("en_US.UTF-8"));
        let set = login_shell_with(vars(&[("LANG", "fr_FR.UTF-8")]));
        assert_eq!(env_change(&set, "LANG"), Change::Inherited);
        let lc_all = login_shell_with(vars(&[("LC_ALL", "de_DE.UTF-8")]));
        assert_eq!(
            env_change(&lc_all, "LANG"),
            Change::Inherited,
            "LC_ALL decides"
        );
    }

    #[test]
    fn app_and_parent_terminal_variables_are_removed() {
        let command = login_shell_with(vars(&[
            ("DYLD_LIBRARY_PATH", "/x"),
            ("DYLD_INSERT_LIBRARIES", "/x.dylib"),
            ("OS_ACTIVITY_DT_MODE", "YES"),
            ("__XCODE_BUILT_PRODUCTS_DIR_PATHS", "/x"),
            ("MTL_DEBUG_LAYER", "1"),
            ("ITERM_SESSION_ID", "w0"),
            ("TERM_SESSION_ID", "abc"),
            ("COLUMNS", "80"),
            ("PATH", "/usr/bin"),
            ("EDITOR", "vim"),
        ]));
        for removed in [
            "DYLD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "OS_ACTIVITY_DT_MODE",
            "__XCODE_BUILT_PRODUCTS_DIR_PATHS",
            "MTL_DEBUG_LAYER",
            "ITERM_SESSION_ID",
            "TERM_SESSION_ID",
            "COLUMNS",
        ] {
            assert_eq!(
                env_change(&command, removed),
                Change::Removed,
                "{removed} removed"
            );
        }
        for kept in ["PATH", "EDITOR"] {
            assert_eq!(
                env_change(&command, kept),
                Change::Inherited,
                "{kept} inherited"
            );
        }
    }

    #[test]
    fn login_names_start_with_a_dash() {
        assert_eq!(login_name(Path::new("/bin/zsh")), "-zsh");
        assert_eq!(login_name(Path::new("/opt/homebrew/bin/fish")), "-fish");
        assert_eq!(login_name(Path::new("/")), "-sh");
    }

    /// End to end: the shell really runs as a login shell in the home folder, with the
    /// environment set up.
    #[test]
    fn the_shell_starts_as_a_login_shell_in_home() {
        // Short path, so the echoed line can't wrap.
        let home = PathBuf::from(format!("/tmp/conch-{}", std::process::id()));
        std::fs::create_dir_all(&home).expect("temp home");
        let home_str = home.to_str().expect("utf-8 temp path").to_owned();
        let mut command = login_shell_with(vars(&[("SHELL", "/bin/sh"), ("HOME", &home_str)]));
        // Nothing but the system profile is read.
        command
            .env("ENV", "")
            .env("BASH_ENV", "")
            .env_remove("LC_ALL");
        let session = Session::spawn(
            command,
            GridSize {
                cols: 200,
                rows: 10,
            },
        )
        .expect("spawn");
        session
            .write_input(b"echo \"[$0][$(pwd -P)][$TERM][$LANG]\"\r".to_vec())
            .expect("input");
        let expected = format!(
            "[-sh][{}][xterm-256color][en_US.UTF-8]",
            home.canonicalize().expect("canonical").display()
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut screen = String::new();
        while Instant::now() < deadline {
            screen = session.screen_text().expect("screen");
            if screen.contains(&expected) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(session);
        let _ = std::fs::remove_dir_all(&home);
        assert!(
            screen.contains(&expected),
            "expected {expected:?} in:\n{screen}"
        );
    }
}
