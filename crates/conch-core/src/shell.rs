//! The command that starts the user's login shell, the way Terminal.app does: the shell from
//! `$SHELL`, started as a login shell (`argv[0]` is `-zsh`), in the home folder, with the
//! environment terminal programs expect.

use std::ffi::{OsStr, OsString};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The shell used when `$SHELL` is missing or not an absolute path (macOS's default).
const FALLBACK_SHELL: &str = "/bin/zsh";

/// `LANG` for programs started without one (apps opened from Finder get no `LANG`), so they use
/// UTF-8.
const FALLBACK_LANG: &str = "en_US.UTF-8";

/// The user's login shell, using this process's environment.
pub fn login_shell() -> Command {
    login_shell_with(|name| std::env::var_os(name))
}

/// [`login_shell`] with the environment read through `env` (for tests).
pub fn login_shell_with(env: impl Fn(&str) -> Option<OsString>) -> Command {
    let shell = env("SHELL")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(FALLBACK_SHELL));
    let home = env("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"));

    let mut command = Command::new(&shell);
    // A leading dash in argv[0] is the traditional way to ask for a login shell; every shell
    // understands it (unlike `-l`, which some don't accept).
    command.arg0(login_name(&shell));
    command
        .current_dir(home)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "Conch")
        .env("TERM_PROGRAM_VERSION", crate::VERSION);
    if env("LANG").is_none_or(|lang| lang.is_empty()) {
        command.env("LANG", FALLBACK_LANG);
    }
    command
}

/// `-` followed by the shell's file name: `/bin/zsh` → `-zsh`.
fn login_name(shell: &Path) -> OsString {
    let mut name = OsString::from("-");
    name.push(shell.file_name().unwrap_or(OsStr::new("sh")));
    name
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use conch_vt::GridSize;

    use super::*;
    use crate::Session;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|&(k, v)| (k.to_owned(), OsString::from(v)))
            .collect();
        move |name| map.get(name).cloned()
    }

    fn env_var(command: &Command, name: &str) -> Option<String> {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    #[test]
    fn uses_the_shell_and_home_from_the_environment() {
        let command = login_shell_with(env_of(&[("SHELL", "/bin/bash"), ("HOME", "/Users/me")]));
        assert_eq!(command.get_program(), "/bin/bash");
        assert_eq!(command.get_current_dir(), Some(Path::new("/Users/me")));
        assert_eq!(
            command.get_args().count(),
            0,
            "no -l: argv[0] makes it a login shell"
        );
    }

    #[test]
    fn falls_back_to_zsh_and_root_without_usable_values() {
        for env in [
            env_of(&[]),
            env_of(&[("SHELL", "zsh"), ("HOME", "relative")]),
        ] {
            let command = login_shell_with(env);
            assert_eq!(command.get_program(), "/bin/zsh");
            assert_eq!(command.get_current_dir(), Some(Path::new("/")));
        }
    }

    #[test]
    fn sets_the_terminal_environment() {
        let command = login_shell_with(env_of(&[("SHELL", "/bin/zsh")]));
        assert_eq!(env_var(&command, "TERM").as_deref(), Some("xterm-256color"));
        assert_eq!(env_var(&command, "COLORTERM").as_deref(), Some("truecolor"));
        assert_eq!(env_var(&command, "TERM_PROGRAM").as_deref(), Some("Conch"));
        assert_eq!(
            env_var(&command, "TERM_PROGRAM_VERSION").as_deref(),
            Some(crate::VERSION)
        );
    }

    #[test]
    fn lang_defaults_to_utf8_only_when_missing() {
        let missing = login_shell_with(env_of(&[]));
        assert_eq!(env_var(&missing, "LANG").as_deref(), Some("en_US.UTF-8"));
        let empty = login_shell_with(env_of(&[("LANG", "")]));
        assert_eq!(env_var(&empty, "LANG").as_deref(), Some("en_US.UTF-8"));
        let set = login_shell_with(env_of(&[("LANG", "fr_FR.UTF-8")]));
        assert_eq!(env_var(&set, "LANG"), None, "inherited unchanged");
    }

    #[test]
    fn login_names_start_with_a_dash() {
        assert_eq!(login_name(Path::new("/bin/zsh")), "-zsh");
        assert_eq!(login_name(Path::new("/opt/homebrew/bin/fish")), "-fish");
        assert_eq!(login_name(Path::new("/")), "-sh");
    }

    /// End to end: the shell really runs as a login shell in the home folder.
    #[test]
    fn the_shell_starts_as_a_login_shell_in_home() {
        let home = std::env::temp_dir().join(format!("conch-login-{}", std::process::id()));
        std::fs::create_dir_all(&home).expect("temp home");
        let home_str = home.to_str().expect("utf-8 temp path").to_owned();
        let command = login_shell_with(env_of(&[("SHELL", "/bin/sh"), ("HOME", &home_str)]));
        let session = Session::spawn(
            command,
            GridSize {
                cols: 120,
                rows: 10,
            },
        )
        .expect("spawn");
        session
            .write_input(b"echo \"[$0][$(pwd -P)][$TERM][$LANG]\"\r".to_vec())
            .expect("input");
        let expected = format!(
            "[-sh][{}][xterm-256color][",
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
