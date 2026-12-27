//! Loads Conch's shell-integration scripts (the `shell-integration` folder of the repository)
//! into the login shell, so it reports where each prompt, command and output starts (OSC 133)
//! and which folder it's in (OSC 7).
//!
//! Nothing is written to the user's files: each shell is pointed at our script through its own
//! start-up mechanism, and the script puts the user's settings back before their files load.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

/// Where the scripts are, for every login shell: macOS's `/bin/bash` can't be loaded
/// automatically, so people source the script from their `.bash_profile` through this.
pub(crate) const DIR_VAR: &str = "CONCH_SHELL_INTEGRATION_DIR";

/// Changes `command` (a login shell, see [`login_shell`](crate::login_shell)) so the shell loads
/// the script in `dir` for it; returns whether it did. `vars` is the environment the command
/// inherits; what the command itself sets or removes wins.
///
/// Every shell gets `CONCH_SHELL_INTEGRATION_DIR`. zsh, fish and bash also get the script
/// loaded, except macOS's `/bin/bash` (3.2), which can't be told to read a file without losing
/// its login start-up, and zsh on a system whose `/etc/zshenv` sets `ZDOTDIR` (see
/// `sets_zdotdir`).
pub fn inject(
    command: &mut Command,
    dir: &Path,
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> bool {
    let env: HashMap<OsString, OsString> = vars.into_iter().collect();
    let shell = Path::new(command.get_program()).to_path_buf();
    command.env(DIR_VAR, dir);
    match shell.file_name().and_then(OsStr::to_str) {
        Some("zsh") if !sets_zdotdir(Path::new(SYSTEM_ZSHENV)) => {
            // Our `.zshenv` puts this back before zsh looks for the user's other files.
            keep(command, &env, "ZDOTDIR", "CONCH_ZSH_ZDOTDIR");
            command.env("ZDOTDIR", dir.join("zsh"));
        }
        // bash expands `ENV`'s value, so a path with these would not mean itself.
        Some("bash") if shell != Path::new("/bin/bash") && !contains(dir, b"$`\\") => {
            // Only an interactive shell in POSIX mode reads a file we can choose (`ENV`), and a
            // login shell doesn't; so it starts as neither, and the script does the rest.
            keep(command, &env, "ENV", "CONCH_BASH_ENV");
            command
                .arg0("bash")
                .arg("--posix")
                .env("ENV", dir.join("bash/conch.bash"))
                .env("CONCH_BASH_LOGIN", "1");
        }
        // fish reads `<folder>/fish/vendor_conf.d` for each folder in this list.
        Some("fish") if !contains(dir, b":") => {
            let old = keep(command, &env, "XDG_DATA_DIRS", "CONCH_FISH_XDG_DATA_DIRS");
            let mut dirs = dir.as_os_str().to_owned();
            dirs.push(":");
            dirs.push(
                old.filter(|old| !old.is_empty())
                    .unwrap_or_else(|| "/usr/local/share:/usr/share".into()),
            );
            command.env("XDG_DATA_DIRS", dirs);
        }
        _ => return false,
    }
    true
}

/// Saves the value the shell would have had for `name` in `saved`, for our script to restore;
/// `saved` is unset if `name` was. Returns the value.
fn keep(
    command: &mut Command,
    env: &HashMap<OsString, OsString>,
    name: &str,
    saved: &str,
) -> Option<OsString> {
    let old = match command.get_envs().find(|(key, _)| *key == name) {
        Some((_, value)) => value.map(OsStr::to_owned),
        None => env.get(OsStr::new(name)).cloned(),
    };
    match &old {
        Some(value) => command.env(saved, value),
        None => command.env_remove(saved),
    };
    old
}

/// zsh reads this before our `.zshenv`.
const SYSTEM_ZSHENV: &str = "/etc/zshenv";

/// Whether the system start-up file `zshenv` touches `ZDOTDIR`. Then our temporary `ZDOTDIR`
/// could be replaced before our `.zshenv` runs (no marks, our variable left behind) or kept by a
/// `${ZDOTDIR:-…}` default and then cleared by us, so the user's own folder would never load.
/// macOS has no `/etc/zshenv`; on systems that do, zsh starts without integration.
fn sets_zdotdir(zshenv: &Path) -> bool {
    std::fs::read(zshenv).is_ok_and(|text| text.windows(7).any(|w| w == b"ZDOTDIR"))
}

fn contains(path: &Path, any: &[u8]) -> bool {
    path.as_os_str().as_bytes().iter().any(|b| any.contains(b))
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use conch_pty::{Pty, WindowSize};
    use conch_vt::GridSize;

    use super::*;
    use crate::{Session, Which, login_shell_with};

    fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|&(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    }

    /// What the command sets a variable to.
    fn set_to(command: &Command, name: &str) -> Option<String> {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    fn injected(shell: &str, env: &[(&str, &str)]) -> (bool, Command) {
        let mut command = Command::new(shell);
        let done = inject(&mut command, Path::new("/si"), vars(env));
        (done, command)
    }

    #[test]
    fn a_system_zshenv_that_touches_zdotdir_turns_zsh_injection_off() {
        let zshenv = std::env::temp_dir().join(format!("conch-zshenv-{}", std::process::id()));
        let _ = std::fs::remove_file(&zshenv);
        assert!(!sets_zdotdir(&zshenv), "no file");
        std::fs::write(&zshenv, "export PATH=/x:$PATH\n").expect("write");
        assert!(!sets_zdotdir(&zshenv));
        std::fs::write(&zshenv, "export ZDOTDIR=${ZDOTDIR:-$HOME/.config/zsh}\n").expect("write");
        assert!(sets_zdotdir(&zshenv));
        let _ = std::fs::remove_file(&zshenv);
    }

    #[test]
    fn zsh_reads_our_zshenv_and_remembers_the_users_zdotdir() {
        let (done, command) = injected("/bin/zsh", &[]);
        assert!(done);
        assert_eq!(set_to(&command, "ZDOTDIR").as_deref(), Some("/si/zsh"));
        assert_eq!(set_to(&command, "CONCH_ZSH_ZDOTDIR"), None);
        assert_eq!(set_to(&command, DIR_VAR).as_deref(), Some("/si"));
        let (_, command) = injected("/bin/zsh", &[("ZDOTDIR", "/me/zsh")]);
        assert_eq!(
            set_to(&command, "CONCH_ZSH_ZDOTDIR").as_deref(),
            Some("/me/zsh")
        );
    }

    #[test]
    fn a_variable_the_command_sets_is_the_users_value() {
        // A profile's `env` is on the command, not in Conch's own environment.
        let mut command = Command::new("/bin/zsh");
        command.env("ZDOTDIR", "/profile/zsh");
        assert!(inject(&mut command, Path::new("/si"), vars(&[])));
        assert_eq!(
            set_to(&command, "CONCH_ZSH_ZDOTDIR").as_deref(),
            Some("/profile/zsh")
        );
    }

    #[test]
    fn bash_starts_in_posix_mode_with_our_env_file() {
        let (done, command) = injected("/opt/homebrew/bin/bash", &[]);
        assert!(done);
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--posix"]);
        assert_eq!(
            set_to(&command, "ENV").as_deref(),
            Some("/si/bash/conch.bash")
        );
        assert_eq!(set_to(&command, "CONCH_BASH_LOGIN").as_deref(), Some("1"));
        assert_eq!(set_to(&command, "CONCH_BASH_ENV"), None);
        let (_, command) = injected("/usr/local/bin/bash", &[("ENV", "/me/env")]);
        assert_eq!(
            set_to(&command, "CONCH_BASH_ENV").as_deref(),
            Some("/me/env")
        );
    }

    #[test]
    fn fish_finds_our_folder_first_among_the_data_folders() {
        let (done, command) = injected("/opt/homebrew/bin/fish", &[]);
        assert!(done);
        assert_eq!(
            set_to(&command, "XDG_DATA_DIRS").as_deref(),
            Some("/si:/usr/local/share:/usr/share")
        );
        assert_eq!(set_to(&command, "CONCH_FISH_XDG_DATA_DIRS"), None);
        let (_, command) = injected("/usr/local/bin/fish", &[("XDG_DATA_DIRS", "/a:/b")]);
        assert_eq!(
            set_to(&command, "XDG_DATA_DIRS").as_deref(),
            Some("/si:/a:/b")
        );
        assert_eq!(
            set_to(&command, "CONCH_FISH_XDG_DATA_DIRS").as_deref(),
            Some("/a:/b")
        );
    }

    #[test]
    fn other_shells_and_unusable_paths_only_get_the_folder() {
        for shell in ["/bin/bash", "/bin/sh", "/bin/tcsh", "/usr/local/bin/nu"] {
            let (done, command) = injected(shell, &[]);
            assert!(!done, "{shell}");
            assert_eq!(
                command.get_envs().filter(|(_, v)| v.is_some()).count(),
                1,
                "{shell}"
            );
            assert_eq!(set_to(&command, DIR_VAR).as_deref(), Some("/si"));
            assert_eq!(command.get_args().count(), 0);
        }
        // fish's list is split at colons; bash expands `$` and backquotes in `ENV`.
        for (shell, dir) in [
            ("/x/fish", "/a:b"),
            ("/x/bash", "/a$b"),
            ("/x/bash", "/a`b"),
        ] {
            let mut command = Command::new(shell);
            assert!(!inject(&mut command, Path::new(dir), vars(&[])), "{dir}");
            assert_eq!(
                command.get_envs().filter(|(_, v)| v.is_some()).count(),
                1,
                "{dir}"
            );
        }
    }

    /// The first of `paths` that exists, or a note that the test is skipped.
    fn installed(paths: &[&'static str]) -> Option<&'static str> {
        let found = paths.iter().copied().find(|path| Path::new(path).exists());
        if found.is_none() {
            println!("skipped: none of {paths:?} is installed");
        }
        found
    }

    /// `shell` started as Conch does, with `files` in a temporary home (returned too) and only
    /// `env` (and `PATH`) from outside. `~` in a value of `env` is that home.
    fn shell_command(
        name: &str,
        shell: &str,
        files: &[(&str, &str)],
        env: &[(&str, &str)],
    ) -> (PathBuf, Command) {
        let home = PathBuf::from(format!("/tmp/conch-si-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for (file, text) in files {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, text).expect("dotfile");
        }
        let home_str = home.to_str().expect("utf-8");
        let mut pairs = vec![
            ("SHELL".to_owned(), shell.to_owned()),
            ("HOME".to_owned(), home_str.to_owned()),
            ("LANG".to_owned(), "en_US.UTF-8".to_owned()),
        ];
        pairs.extend(
            env.iter()
                .map(|&(k, v)| (k.to_owned(), v.replace('~', home_str))),
        );
        let env: Vec<(OsString, OsString)> =
            pairs.iter().map(|(k, v)| (k.into(), v.into())).collect();
        let mut command = login_shell_with(env.clone());
        // Nothing of the real user's environment gets in.
        for (name, _) in std::env::vars_os() {
            if name != "PATH" && !command.get_envs().any(|(key, _)| key == name) {
                command.env_remove(name);
            }
        }
        command.envs(env.clone());
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shell-integration");
        let scripts = scripts.canonicalize().expect("the scripts folder");
        inject(&mut command, &scripts, env);
        (home, command)
    }

    /// A real shell in a terminal, with a temporary home, and what it has printed.
    struct Shell {
        pty: Pty,
        output: Arc<Mutex<Vec<u8>>>,
        /// How far [`Shell::wait`] has matched.
        seen: usize,
        home: PathBuf,
    }

    impl Drop for Shell {
        fn drop(&mut self) {
            let _ = self.pty.kill();
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    impl Shell {
        /// Starts `shell` (see [`shell_command`]).
        fn start(name: &str, shell: &str, files: &[(&str, &str)], env: &[(&str, &str)]) -> Self {
            let (home, command) = shell_command(name, shell, files, env);
            let pty = Pty::spawn(
                command,
                WindowSize {
                    cols: 200,
                    rows: 24,
                },
            )
            .expect("spawn");
            let mut reader = pty.reader().expect("reader");
            let mut writer = pty.writer().expect("writer");
            let output = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&output);
            std::thread::spawn(move || {
                let mut buffer = [0_u8; 4096];
                while let Ok(n @ 1..) = reader.read(&mut buffer) {
                    let read = &buffer[..n];
                    sink.lock().expect("output").extend_from_slice(read);
                    // fish asks the terminal about itself and waits for the answer.
                    if find(read, b"\x1b[c").or(find(read, b"\x1b[0c")).is_some() {
                        let _ = writer.write_all(b"\x1b[?62;22c");
                    }
                    if find(read, b"\x1b[6n").is_some() {
                        let _ = writer.write_all(b"\x1b[1;1R");
                    }
                }
            });
            Self {
                pty,
                output,
                seen: 0,
                home,
            }
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.output.lock().expect("output")).into_owned()
        }

        /// Waits for `needle` to be printed after what earlier waits matched.
        fn wait(&mut self, needle: &str) {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let found = find(
                    &self.output.lock().expect("output")[self.seen..],
                    needle.as_bytes(),
                );
                if let Some(at) = found {
                    self.seen += at + needle.len();
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "no {needle:?} after byte {} of {:?}",
                    self.seen,
                    self.text()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn send(&mut self, line: &str) {
            self.pty.write_all(line.as_bytes()).expect("input");
            self.pty.write_all(b"\r").expect("input");
        }

        /// Waits for a prompt, runs `line`, and waits for its marks.
        fn run(&mut self, line: &str, encoded: &str, status: u8) {
            self.wait("\x1b]133;B");
            self.send(line);
            self.wait(&format!("\x1b]133;C;cmdline_url={encoded}"));
            self.wait(&format!("\x1b]133;D;{status}"));
        }

        /// The marks every shell sends, for a command that works, one that fails, an empty line
        /// and a command with characters that need encoding.
        fn check_marks(&mut self) {
            self.wait("\x1b]7;file://");
            self.wait("\x1b]133;A");
            self.run("echo hi", "echo%20hi", 0);
            self.wait("\x1b]7;file://");
            self.wait("\x1b]133;A");
            self.run("false", "false", 1);
            self.wait("\x1b]133;B");
            self.send("");
            self.run("echo 'é;%'", "echo%20%27%C3%A9%3B%25%27", 0);
            assert_eq!(
                self.text().matches("\x1b]133;D").count(),
                3,
                "an empty line has no status: {:?}",
                self.text()
            );
        }

        /// Types `line` and waits until it prints `expected`.
        fn expect(&mut self, line: &str, expected: &str) {
            self.wait("\x1b]133;B");
            self.send(line);
            self.wait(expected);
        }
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    /// What a zsh or bash child of the shell has of ours: no hooks, no private variables.
    const LEFT_OVER: &str = "env | grep '^CONCH_' | grep -vc SHELL_INTEGRATION_DIR";

    const ZSHRC: &str = "setopt nounset\nautoload -Uz add-zsh-hook\nMINE=from-zshrc\n\
        precmd() { print -n \"[pc:$?]\" }\nframework() { PS1='X> ' }\nadd-zsh-hook precmd framework\n";

    /// The whole way: a real zsh with our script, and the session's command log.
    #[test]
    fn a_zsh_command_is_logged() {
        let Some(zsh) = installed(&["/bin/zsh"]) else {
            return;
        };
        let (home, command) = shell_command("log", zsh, &[(".zshrc", "PS1='X> '\n")], &[]);
        let session = Session::spawn(command, GridSize { cols: 80, rows: 24 }).expect("session");
        let until = |what: &str, ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ready() {
                assert!(Instant::now() < deadline, "no {what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        until("prompt", &|| {
            !session.commands().expect("commands").is_empty()
        });
        session.write_input("echo hi\r").expect("input");
        until("finished command", &|| {
            let commands = session.commands().expect("commands");
            commands.iter().any(|command| command.finished.is_some())
        });
        let commands = session.commands().expect("commands");
        let ran: Vec<_> = commands.iter().filter(|c| c.output_row.is_some()).collect();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].exit_code, Some(0));
        let text = session.command_text(Which::Last).expect("command");
        assert_eq!(text.as_deref(), Some("echo hi"));
        let output = session.output_text(Which::Last).expect("output");
        assert_eq!(output.as_deref(), Some("hi"));
        drop(session);
        let _ = std::fs::remove_dir_all(home);
    }

    /// Edit > Clear Buffer at a real shell's prompt: the prompt and the typed text move to the
    /// top, nothing is sent to the shell, and the command then runs and is logged as usual.
    /// `prompt` is what the shell's prompt and the typed text look like.
    fn check_clear_buffer(name: &str, shell: &str, files: &[(&str, &str)], prompt: &str) {
        let (home, command) = shell_command(
            name,
            shell,
            files,
            &[("BASH_SILENCE_DEPRECATION_WARNING", "1")],
        );
        let session = Session::spawn(command, GridSize { cols: 80, rows: 24 }).expect("session");
        let until = |what: &str, ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !ready() {
                assert!(
                    Instant::now() < deadline,
                    "no {what} in {name}: {:?}\n{:?}",
                    session.screen_text(),
                    session.commands()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let screen = || session.screen_text().expect("screen");
        let history = || {
            let bar = session.scrollbar().expect("scrollbar");
            bar.total - bar.len
        };
        until("prompt", &|| session.at_prompt() && screen().contains("X>"));
        session.write_input("seq 1 200\r").expect("input");
        until("output", &|| {
            let commands = session.commands().expect("commands");
            commands.iter().any(|c| c.finished.is_some()) && session.at_prompt()
        });
        assert!(history() > 100);
        session.write_input("echo typed").expect("input");
        until("typed", &|| screen().contains("X> echo typed"));
        // Twice: the second time finds the moved prompt still known to be one.
        for _ in 0..2 {
            session.clear_buffer().expect("clear");
            until("clear", &|| history() == 0);
            assert_eq!(screen().trim_end(), prompt, "{name}");
            assert!(session.at_prompt(), "{name}");
            assert!(!session.has_commands(), "{name}");
            let commands = session.commands().expect("commands");
            assert_eq!(commands.len(), 1, "{name}: {commands:?}");
            assert_eq!(commands[0].prompt_row, 0, "{name}");
        }
        session.write_input("\r").expect("input");
        until("finished command", &|| {
            let commands = session.commands().expect("commands");
            commands
                .iter()
                .any(|c| c.finished.is_some() && c.prompt_row == 0)
        });
        // Anything more sent to the shell (^L in vi mode types itself) would be in here.
        let text = session.command_text(Which::Last).expect("command");
        assert_eq!(text.as_deref(), Some("echo typed"), "{name}");
        let output = session.output_text(Which::Last).expect("output");
        assert_eq!(output.as_deref(), Some("typed"), "{name}");
        drop(session);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn clearing_keeps_a_zsh_prompt() {
        let Some(zsh) = installed(&["/bin/zsh"]) else {
            return;
        };
        for (name, zshrc, prompt) in [
            ("clear-zsh", "bindkey -e\nPS1='X> '\n", "X> echo typed"),
            ("clear-zsh-vi", "bindkey -v\nPS1='X> '\n", "X> echo typed"),
            (
                "clear-zsh-two-lines",
                "PS1=$'top\\nX> '\n",
                "top\nX> echo typed",
            ),
        ] {
            check_clear_buffer(name, zsh, &[(".zshrc", zshrc)], prompt);
        }
    }

    #[test]
    fn clearing_keeps_a_bash_prompt() {
        let Some(bash) = installed(&["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]) else {
            return;
        };
        for (name, profile) in [
            ("clear-bash", "set -o emacs\nPS1='X> '\n"),
            ("clear-bash-vi", "set -o vi\nPS1='X> '\n"),
        ] {
            check_clear_buffer(name, bash, &[(".bash_profile", profile)], "X> echo typed");
        }
    }

    #[test]
    fn clearing_keeps_a_fish_prompt() {
        if let Some(fish) = installed(&["/opt/homebrew/bin/fish", "/usr/local/bin/fish"]) {
            let config = "set -g fish_greeting\nfunction fish_prompt; echo -n 'X> '; end\n\
                function fish_right_prompt; end\nset -g fish_autosuggestion_enabled 0\n";
            check_clear_buffer(
                "clear-fish",
                fish,
                &[(".config/fish/config.fish", config)],
                "X> echo typed",
            );
        }
    }

    #[test]
    fn zsh_marks_prompts_commands_and_folders() {
        let Some(zsh) = installed(&["/bin/zsh"]) else {
            return;
        };
        let mut shell = Shell::start(
            "zsh",
            zsh,
            &[(".zshenv", "FIRST=from-zshenv\n"), (".zshrc", ZSHRC)],
            &[],
        );
        // The mark follows the prompt even though another hook rewrites it every time,
        // the first time too.
        shell.wait("X> ");
        shell.wait("\x1b]133;B");
        shell.seen = 0;
        shell.check_marks();
        // From the second prompt on it is part of the prompt, so a redraw sends it again.
        assert!(shell.text().contains("X> \x1b]133;B"), "{:?}", shell.text());
        shell.run("false", "false", 1);
        // zsh runs the user's `precmd` before any hook, and it sees the status too.
        assert!(shell.text().contains("[pc:1]"), "{:?}", shell.text());
        shell.expect(
            "echo \"[$FIRST][$MINE][${ZDOTDIR-unset}][${CONCH_ZSH_ZDOTDIR-unset}]\"",
            "[from-zshenv][from-zshrc][unset][unset]",
        );
        shell.expect(
            &format!(
                "/bin/zsh -i -c 'echo \"child:${{+functions[__conch_precmd]}}:$({LEFT_OVER})\"'"
            ),
            "child:0:0",
        );
    }

    #[test]
    fn zsh_keeps_the_users_zdotdir() {
        let Some(zsh) = installed(&["/bin/zsh"]) else {
            return;
        };
        let mut shell = Shell::start(
            "zdotdir",
            zsh,
            &[
                ("zd/.zshenv", "FIRST=from-zshenv\n"),
                ("zd/.zshrc", "MINE=from-zshrc\n"),
            ],
            &[("ZDOTDIR", "~/zd")],
        );
        shell.check_marks();
        shell.expect(
            "echo \"[$FIRST][$MINE][${ZDOTDIR#$HOME}]\"",
            "[from-zshenv][from-zshrc][/zd]",
        );
    }

    const BASH_PROFILE: &str =
        "set -u\nMINE=from-profile\nPROMPT_COMMAND='printf \"[pc:%s]\" $?; PS1=\"X> \";'\n";

    #[test]
    fn bash_marks_prompts_commands_and_folders() {
        let Some(bash) = installed(&["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]) else {
            return;
        };
        let mut shell = Shell::start("bash", bash, &[(".bash_profile", BASH_PROFILE)], &[]);
        shell.wait("X> \x1b]133;B");
        shell.seen = 0;
        shell.check_marks();
        shell.run("false", "false", 1);
        shell.wait("[pc:1]");
        shell.expect("false", "[pc:1]");
        shell.expect("echo \"[$?]\"", "[1]");
        shell.expect(": last; echo \"[$_]\"", "[last]");
        shell.expect(
            "shopt -q inherit_errexit || shopt -qo posix || echo \"[$MINE][${ENV-unset}][${HISTFILE##*/}]\"",
            "[from-profile][unset][.bash_history]",
        );
        shell.expect(
            &format!("\"$BASH\" -i -c 'echo \"child:$(type -t __conch_precmd):$({LEFT_OVER})\"'"),
            "child::0",
        );
    }

    #[test]
    fn bash_keeps_the_users_env_and_array_prompt_command() {
        let Some(bash) = installed(&["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]) else {
            return;
        };
        let mut shell = Shell::start(
            "bash-env",
            bash,
            &[(
                ".profile",
                "PROMPT_COMMAND=('printf \"[one:%s]\" $?' 'printf \"[two]\"')\n",
            )],
            &[("ENV", "~/env")],
        );
        shell.check_marks();
        shell.expect("false", "[one:1][two]");
        shell.expect("echo \"[${ENV#$HOME}]\"", "[/env]");
    }

    /// macOS's own bash, set up by hand as the README says.
    #[test]
    fn old_bash_marks_once_sourced_from_its_profile() {
        let profile = "MINE=from-profile\nPROMPT_COMMAND='printf \"[pc:%s]\" $?;'\n\
            [ -r \"${CONCH_SHELL_INTEGRATION_DIR-}/bash/conch.bash\" ] && . \"$CONCH_SHELL_INTEGRATION_DIR/bash/conch.bash\"\n\
            set -u\n";
        let mut shell = Shell::start(
            "bash32",
            "/bin/bash",
            &[(".bash_profile", profile)],
            &[("BASH_SILENCE_DEPRECATION_WARNING", "1")],
        );
        shell.check_marks();
        shell.run("false", "false", 1);
        shell.wait("[pc:1]");
        shell.expect("shopt -q login_shell && echo \"[$MINE]\"", "[from-profile]");
    }

    /// Copy Command of a typed multi-line command, when the shell didn't send it (here with
    /// history off): the `> ` of the continuation lines isn't part.
    #[test]
    fn a_bash_command_read_from_the_screen_has_no_continuation_prompts() {
        for bash in ["/bin/bash", "/opt/homebrew/bin/bash"] {
            let Some(bash) = installed(&[bash]) else {
                continue;
            };
            let profile = "PS1='X> '\nset +o history\n\
                [ -r \"${CONCH_SHELL_INTEGRATION_DIR-}/bash/conch.bash\" ] && . \"$CONCH_SHELL_INTEGRATION_DIR/bash/conch.bash\"\n";
            let (home, command) = shell_command(
                "ps2",
                bash,
                &[(".bash_profile", profile)],
                &[("BASH_SILENCE_DEPRECATION_WARNING", "1")],
            );
            let session =
                Session::spawn(command, GridSize { cols: 80, rows: 24 }).expect("session");
            let finished = |count: usize| {
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    let commands = session.commands().expect("commands");
                    if commands.iter().filter(|c| c.finished.is_some()).count() >= count
                        && commands.last().is_some_and(|c| c.output_row.is_none())
                    {
                        return;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "{}",
                        session.screen_text().expect("screen")
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            finished(0);
            session
                .write_input("echo 'one\rtwo > three'\r")
                .expect("input");
            finished(1);
            let text = session.command_text(Which::Last).expect("command");
            assert_eq!(text.as_deref(), Some("echo 'one\ntwo > three'"), "{bash}");
            drop(session);
            let _ = std::fs::remove_dir_all(home);
        }
    }

    /// With prompt expansion turned off, nothing of the marks shows as text.
    #[test]
    fn prompts_that_are_not_expanded_show_no_wrappers() {
        let zshrc = "PS1='X> '\nsetopt no_prompt_percent\n";
        if let Some(zsh) = installed(&["/bin/zsh"]) {
            let mut shell = Shell::start("nopercent", zsh, &[(".zshrc", zshrc)], &[]);
            shell.check_marks();
            assert!(!shell.text().contains("%{"), "{:?}", shell.text());
        }
        if let Some(bash) = installed(&["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]) {
            let profile = "PS1='X> '\nshopt -u promptvars\n";
            let mut shell = Shell::start("novars", bash, &[(".bash_profile", profile)], &[]);
            shell.expect("echo hi", "hi");
            shell.wait("\x1b]133;B");
            assert!(!shell.text().contains("__conch"), "{:?}", shell.text());
        }
    }

    #[test]
    fn fish_marks_prompts_commands_and_folders() {
        let Some(fish) = installed(&["/opt/homebrew/bin/fish", "/usr/local/bin/fish"]) else {
            return;
        };
        let mut shell = Shell::start(
            "fish",
            fish,
            &[(".config/fish/config.fish", "set -g MINE from-config\n")],
            &[],
        );
        shell.check_marks();
        shell.expect(
            "echo \"[$MINE]\"(set -q XDG_DATA_DIRS; or echo '[unset]')",
            "[from-config][unset]",
        );
        shell.expect(
            "fish -i -c 'echo child:(functions -q __conch_mark_prompts; and echo 1; or echo 0):(env | grep ^CONCH_ | grep -vc SHELL_INTEGRATION_DIR)'",
            "child:0:0",
        );
    }

    /// fish 3 doesn't mark anything itself; fish 4 with its own marks turned off stands in for
    /// it, and the script's marks are turned on by hand.
    #[test]
    fn the_fish_script_marks_for_a_fish_that_does_not() {
        let Some(fish) = installed(&["/opt/homebrew/bin/fish", "/usr/local/bin/fish"]) else {
            return;
        };
        let mut shell = Shell::start(
            "fish3",
            fish,
            &[(
                ".config/fish/config.fish",
                "function fish_prompt; echo -n \"X$status> \"; end\n__conch_mark_prompts\n",
            )],
            &[
                ("fish_features", "no-mark-prompt"),
                ("XDG_DATA_DIRS", "~/data"),
            ],
        );
        shell.wait("\x1b]133;A\x07");
        shell.seen = 0;
        shell.check_marks();
        shell.run("false", "false", 1);
        shell.wait("X1> \x1b]133;B\x07");
        // A prompt defined again during the session keeps the mark, as does one that calls the
        // function it replaces.
        shell.send("function fish_prompt; echo -n 'N> '; end");
        shell.wait("N> \x1b]133;B\x07");
        shell.send(
            "functions -c fish_prompt theirs; function fish_prompt; theirs; echo -n '+ '; end",
        );
        shell.wait("+ \x1b]133;B\x07");
        shell.send("string replace $HOME '' \"[$XDG_DATA_DIRS]\"");
        shell.wait("[/data]");
    }
}
