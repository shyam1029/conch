//! Run a program in a pseudo-terminal (PTY).
//!
//! A PTY is a pair of connected devices that the kernel creates together:
//!
//! - the **master** side, which the terminal emulator (Conch) keeps: whatever the program prints
//!   can be read from it, and whatever is written to it arrives at the program as keyboard input;
//! - the **slave** side, which the program (usually a shell) gets as its stdin, stdout and stderr.
//!   To the program it looks exactly like a real terminal: `isatty` is true, it has a window size,
//!   and Ctrl-C produces `SIGINT`.
//!
//! The kernel's terminal driver sits in between and handles echo, line editing and signals.
//!
//! ```no_run
//! use std::io::{Read, Write};
//! use std::process::Command;
//! use conch_pty::{Pty, WindowSize};
//!
//! let mut pty = Pty::spawn(Command::new("/bin/zsh"), WindowSize { cols: 80, rows: 24 })?;
//! pty.write_all(b"echo hello\r")?;
//!
//! let mut output = [0_u8; 4096];
//! let n = pty.reader()?.read(&mut output)?;
//! # Ok::<(), std::io::Error>(())
//! ```

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};

use rustix::fs::{Mode, OFlags};
use rustix::io::{Errno, FdFlags};
use rustix::pty::OpenptFlags;
use rustix::termios::Winsize;

/// A terminal size in cells, as the program sees it (`stty size`, `$COLUMNS`, `ioctl(TIOCGWINSZ)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSize {
    /// Width in cells.
    pub cols: u16,
    /// Height in cells.
    pub rows: u16,
}

impl WindowSize {
    fn to_winsize(self) -> Winsize {
        // Pixel sizes stay 0 until the renderer (M1) knows the cell size.
        Winsize {
            ws_row: self.rows,
            ws_col: self.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }
    }
}

/// A program running in a pseudo-terminal, plus the master side of that terminal.
///
/// - **Output:** read the program's output from [`Pty::reader`].
/// - **Input:** write keyboard input with [`Write`] (`pty.write_all(b"ls\r")`).
/// - **Size:** [`Pty::resize`] changes the window size; the program gets `SIGWINCH`.
///
/// When the program and everything it started have exited, reads return either `Ok(0)` or an
/// `EIO` error, depending on timing; [`is_closed`] recognises both.
///
/// Dropping a `Pty` kills the program if it's still running, waits for it (so it doesn't linger
/// as a zombie process), and then closes the master side, which hangs up the terminal for any
/// other process still attached to it.
#[derive(Debug)]
pub struct Pty {
    master: File,
    child: Child,
}

impl Pty {
    /// Starts `command` with a new pseudo-terminal of the given size as its terminal.
    ///
    /// The command's stdin, stdout and stderr are replaced by the terminal, and the program
    /// becomes the leader of a new session with the terminal as its *controlling terminal* (what
    /// a shell needs for job control and Ctrl-C). Everything else, such as arguments, environment
    /// (including `TERM`) and working directory, is taken from `command` as given.
    ///
    /// # Errors
    ///
    /// Any error from creating the terminal or starting the program, for example
    /// [`io::ErrorKind::NotFound`] if the program doesn't exist.
    pub fn spawn(mut command: Command, size: WindowSize) -> io::Result<Self> {
        let (master, slave) = open_pair(size)?;

        command
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));

        // SAFETY: the closure runs in the child process between `fork` and `exec`, where only
        // async-signal-safe operations are allowed (no allocation, no locks, no shared Rust
        // state). It makes exactly two raw system calls through rustix (`setsid` and the
        // `TIOCSCTTY` ioctl on fd 0, which the standard library has already pointed at the
        // slave), and converting an error code to `io::Error` doesn't allocate.
        unsafe {
            command.pre_exec(|| {
                // New session: the child leaves Conch's session and process group...
                rustix::process::setsid()?;
                // ...and its terminal (stdin) becomes the session's controlling terminal.
                rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
                Ok(())
            });
        }

        let child = command.spawn()?;
        // `command` still holds the parent's copies of the slave side. Close them now: while any
        // copy is open in this process, reads from the master would never report end-of-file.
        drop(command);

        Ok(Self {
            master: File::from(master),
            child,
        })
    }

    /// A new handle for reading the program's output, typically moved to a reader thread.
    ///
    /// Reads block until output is available, unless the handles were made non-blocking with
    /// [`set_nonblocking`] (all of them share that setting, this `Pty`'s own included).
    ///
    /// # Errors
    ///
    /// If the handle can't be duplicated (for example, too many open files).
    pub fn reader(&self) -> io::Result<File> {
        self.master.try_clone()
    }

    /// A new handle for writing the program's input, typically moved to a writer thread.
    /// Writes block while the program isn't reading and its input buffer is full (or return
    /// `WouldBlock`, after [`set_nonblocking`]).
    ///
    /// # Errors
    ///
    /// If the handle can't be duplicated (out of file descriptors).
    pub fn writer(&self) -> io::Result<File> {
        self.master.try_clone()
    }

    /// Changes the window size. The kernel sends `SIGWINCH` to the program in the foreground, so
    /// full-screen programs like `vim` redraw at the new size.
    ///
    /// # Errors
    ///
    /// If the kernel rejects the change.
    pub fn resize(&self, size: WindowSize) -> io::Result<()> {
        rustix::termios::tcsetwinsize(&self.master, size.to_winsize())?;
        Ok(())
    }

    /// The current window size.
    ///
    /// # Errors
    ///
    /// If the kernel can't report it.
    pub fn size(&self) -> io::Result<WindowSize> {
        let winsize = rustix::termios::tcgetwinsize(&self.master)?;
        Ok(WindowSize {
            cols: winsize.ws_col,
            rows: winsize.ws_row,
        })
    }

    /// The program's process ID.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// A probe for the program in the foreground, usable from any thread while this `Pty` lives
    /// (it holds its own handle to the terminal; drop it before the `Pty` so the hang-up signal
    /// isn't delayed).
    ///
    /// # Errors
    ///
    /// If the terminal's handle can't be duplicated.
    pub fn foreground_probe(&self) -> io::Result<ForegroundProbe> {
        Ok(ForegroundProbe {
            master: self.master.try_clone()?,
            shell: i32::try_from(self.child.id()).unwrap_or(i32::MAX),
        })
    }

    /// The program's exit status if it has exited, without waiting.
    ///
    /// # Errors
    ///
    /// If the status can't be read.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Waits for the program to exit and returns its exit status.
    ///
    /// # Errors
    ///
    /// If the status can't be read.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    /// Kills the program (`SIGKILL`).
    ///
    /// # Errors
    ///
    /// If the signal can't be sent.
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.kill()
    }
}

impl Write for Pty {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.master.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.master.flush()
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // Errors are ignored: there's nothing useful to do with them while dropping.
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
        // Reap the process so it doesn't stay behind as a zombie.
        let _ = self.child.wait();
        // `self.master` is closed after this, when the fields are dropped.
    }
}

/// Makes reads and writes on `file` (and every handle sharing its open file, such as the
/// pseudo-terminal's reader and writer) return `WouldBlock` instead of waiting.
///
/// # Errors
///
/// Whatever `fcntl` reports.
pub fn set_nonblocking(file: &impl AsFd) -> io::Result<()> {
    let flags = rustix::fs::fcntl_getfl(file)?;
    rustix::fs::fcntl_setfl(file, flags | rustix::fs::OFlags::NONBLOCK)?;
    Ok(())
}

/// Waits until `file` can be read (or has closed: the read then says so).
///
/// # Errors
///
/// Whatever `poll` reports.
pub fn wait_readable(file: &impl AsFd) -> io::Result<()> {
    wait(file, rustix::event::PollFlags::IN, None).map(|_| ())
}

/// Waits up to `timeout` until `file` can take more bytes; whether it can.
///
/// # Errors
///
/// Whatever `poll` reports.
pub fn wait_writable(file: &impl AsFd, timeout: std::time::Duration) -> io::Result<bool> {
    wait(file, rustix::event::PollFlags::OUT, Some(timeout))
}

fn wait(
    file: &impl AsFd,
    events: rustix::event::PollFlags,
    timeout: Option<std::time::Duration>,
) -> io::Result<bool> {
    let timeout = timeout
        .map(rustix::event::Timespec::try_from)
        .transpose()
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    loop {
        let mut fds = [rustix::event::PollFd::new(file, events)];
        match rustix::event::poll(&mut fds, timeout.as_ref()) {
            // Not an open file: waiting again would spin.
            Ok(_) if fds[0].revents().contains(rustix::event::PollFlags::NVAL) => {
                return Err(Errno::BADF.into());
            }
            Ok(ready) => return Ok(ready > 0),
            Err(Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
}

/// Whether a read error means the terminal's program side has closed (all programs exited).
///
/// On macOS, reading the master side after the last program exits can fail with `EIO` instead of
/// returning `Ok(0)`. Treat both as end-of-file.
pub fn is_closed(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::IO.raw_os_error())
}

/// Opens a new master/slave pair with the given window size.
fn open_pair(size: WindowSize) -> io::Result<(OwnedFd, OwnedFd)> {
    let master = rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    // macOS's `posix_openpt` doesn't accept O_CLOEXEC, so set close-on-exec right after: the
    // program must never inherit the master side.
    rustix::io::fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    rustix::pty::grantpt(&master)?;
    rustix::pty::unlockpt(&master)?;

    let slave_path = rustix::pty::ptsname(&master, Vec::new())?;
    let slave = rustix::fs::open(
        slave_path.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;

    rustix::termios::tcsetwinsize(&master, size.to_winsize())?;
    Ok((master, slave))
}

/// Tells which program is in the terminal's foreground (see [`Pty::foreground_probe`]).
#[derive(Debug)]
pub struct ForegroundProbe {
    master: File,
    shell: i32,
}

impl ForegroundProbe {
    /// Whether the shell itself is in the foreground (no program it started is): also true if
    /// that can't be told (the terminal has closed).
    pub fn shell_in_front(&self) -> bool {
        rustix::termios::tcgetpgrp(&self.master)
            .map_or(true, |group| group.as_raw_nonzero().get() == self.shell)
    }

    /// The folder the terminal is in: the foreground program's (a nested shell's, say) if it
    /// can be read, else the shell's. `None` once the shell has exited.
    pub fn folder(&self) -> Option<std::path::PathBuf> {
        let group = rustix::termios::tcgetpgrp(&self.master)
            .ok()
            .map(|pid| pid.as_raw_nonzero().get());
        // The group leader: its process ID can't be reused while its group exists.
        group
            .filter(|&group| group != self.shell)
            .and_then(process_folder)
            .or_else(|| self.shell_folder())
    }

    /// The shell's current folder: where it was started or last changed to (`cd`). `None` once
    /// it has exited.
    pub fn shell_folder(&self) -> Option<std::path::PathBuf> {
        // Still Conch's child: once the shell has exited and been reaped, its process ID can be
        // reused by another process.
        let parent = short_info(self.shell)?.ppid;
        if parent != std::process::id() {
            return None;
        }
        process_folder(self.shell)
    }

    /// The program in the foreground when it isn't the shell itself, such as `vim`, `ssh`,
    /// `sudo` or `cat file | less`: closing the terminal would interrupt it. Its name is the
    /// process group leader's, or the newest member's if the leader has exited (as in a pipeline
    /// whose first command finished); `"a program"` if no member can be named. `None` while the
    /// shell itself is in the foreground, or once the terminal has closed.
    ///
    /// Shells give each command its own process group only with job control (interactive
    /// shells); a program the shell `exec`s, or a background job, isn't reported.
    pub fn program(&self) -> Option<String> {
        let group = rustix::termios::tcgetpgrp(&self.master)
            .ok()?
            .as_raw_nonzero()
            .get();
        if group == self.shell {
            return None;
        }
        let members = group_members(group);
        if members.is_empty() {
            return None;
        }
        let leader = members
            .contains(&group)
            .then(|| short_name(group))
            .flatten();
        let newest = || members.iter().max().and_then(|&pid| short_name(pid));
        Some(
            leader
                .or_else(newest)
                .unwrap_or_else(|| "a program".to_owned()),
        )
    }
}

/// The processes in process group `group` (at most 256).
fn group_members(group: i32) -> Vec<i32> {
    let mut pids = vec![0_i32; 256];
    let Ok(bytes) = libc::c_int::try_from(pids.len() * std::mem::size_of::<i32>()) else {
        return Vec::new();
    };
    // SAFETY: `pids` is writable for `bytes` bytes; proc_listpgrppids writes at most that many
    // and returns how many process IDs it wrote (0 or less on failure).
    let count = unsafe { libc::proc_listpgrppids(group, pids.as_mut_ptr().cast(), bytes) };
    let count = usize::try_from(count).unwrap_or(0).min(pids.len());
    pids.truncate(count);
    pids.retain(|&pid| pid > 0);
    pids
}

/// `struct proc_bsdshortinfo` (`sys/proc_info.h`), which libc doesn't define: unlike `proc_name`,
/// it can be read for other users' processes (such as `sudo`).
#[repr(C)]
#[derive(Default)]
struct ProcBsdShortInfo {
    pid: u32,
    ppid: u32,
    pgid: u32,
    status: u32,
    comm: [u8; 16],
    flags: u32,
    uid: u32,
    gid: u32,
    ruid: u32,
    rgid: u32,
    svuid: u32,
    svgid: u32,
    rfu: u32,
}

/// `PROC_PIDT_SHORTBSDINFO` (`sys/proc_info.h`).
const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;

/// A process's short BSD information (name, parent, group), if it exists.
fn short_info(pid: i32) -> Option<ProcBsdShortInfo> {
    let mut info = ProcBsdShortInfo::default();
    let size = libc::c_int::try_from(std::mem::size_of::<ProcBsdShortInfo>()).ok()?;
    // SAFETY: `info` is a writable `proc_bsdshortinfo` of `size` bytes (the layout of
    // `sys/proc_info.h`: 64 bytes); proc_pidinfo writes at most that and returns the bytes written.
    let written =
        unsafe { libc::proc_pidinfo(pid, PROC_PIDT_SHORTBSDINFO, 0, (&raw mut info).cast(), size) };
    (written == size).then_some(info)
}

/// A process's short name (as `ps -c` shows it, at most 16 bytes), if it exists.
fn short_name(pid: i32) -> Option<String> {
    let info = short_info(pid)?;
    let end = info
        .comm
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(info.comm.len());
    let name = String::from_utf8_lossy(&info.comm[..end]).into_owned();
    (!name.is_empty()).then_some(name)
}

const _: () = assert!(std::mem::size_of::<ProcBsdShortInfo>() == 64);

/// A process's current folder, if it exists and can be asked about (it's ours).
fn process_folder(pid: i32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_vnodepathinfo>()).ok()?;
    // SAFETY: `info` is a writable `proc_vnodepathinfo` of `size` bytes; proc_pidinfo writes at
    // most that and returns the bytes written.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: all-zero bytes are a valid value of this plain C struct, and proc_pidinfo filled
    // it in completely (it wrote `size` bytes).
    let info = unsafe { info.assume_init() };
    // The path is a NUL-terminated C string in a fixed buffer (MAXPATHLEN bytes).
    let bytes: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .map(|&c| c.cast_unsigned())
        .take_while(|&b| b != 0)
        .collect();
    let path = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&bytes));
    path.is_absolute().then_some(path)
}

/// This machine's host name (as `hostname` shows it), if it has one.
pub fn host_name() -> Option<String> {
    let mut buffer = [0_u8; 256];
    // SAFETY: `buffer` is writable for its length; gethostname writes at most that many bytes.
    let code = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if code != 0 {
        return None;
    }
    // Not NUL-terminated if it was cut short: then the whole buffer is the (shortened) name.
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    let name = String::from_utf8_lossy(&buffer[..end]).into_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use rustix::process::Pid;

    use super::*;

    const SIZE: WindowSize = WindowSize { cols: 80, rows: 24 };

    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    /// Reads until the program side closes and returns everything as text.
    fn read_to_close(pty: &Pty) -> String {
        let mut reader = pty.reader().expect("reader");
        let mut output = Vec::new();
        let mut buf = [0_u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => output.extend_from_slice(&buf[..n]),
                Err(e) if is_closed(&e) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => panic!("read failed: {e}"),
            }
        }
        String::from_utf8_lossy(&output).into_owned()
    }

    /// Reads until the output contains `needle`, and returns everything read so far.
    fn read_until(reader: &mut File, needle: &str) -> String {
        let mut output = Vec::new();
        let mut buf = [0_u8; 4096];
        while !String::from_utf8_lossy(&output).contains(needle) {
            match reader.read(&mut buf) {
                Ok(0) => panic!("closed before {needle:?} appeared"),
                Ok(n) => output.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => panic!("read failed before {needle:?} appeared: {e}"),
            }
        }
        String::from_utf8_lossy(&output).into_owned()
    }

    #[test]
    fn program_output_comes_back_through_the_master() {
        let mut pty = Pty::spawn(sh("echo hi"), SIZE).expect("spawn");
        // The terminal driver turns "\n" into "\r\n" on output (the ONLCR setting).
        assert_eq!(read_to_close(&pty), "hi\r\n");
        assert!(pty.wait().expect("wait").success());
    }

    #[test]
    fn exit_status_is_reported() {
        let mut pty = Pty::spawn(sh("exit 3"), SIZE).expect("spawn");
        read_to_close(&pty);
        assert_eq!(pty.wait().expect("wait").code(), Some(3));
    }

    #[test]
    fn program_sees_a_terminal_on_all_three_streams() {
        let pty = Pty::spawn(
            sh("[ -t 0 ] && [ -t 1 ] && [ -t 2 ] && echo is-a-tty"),
            SIZE,
        )
        .expect("spawn");
        assert_eq!(read_to_close(&pty), "is-a-tty\r\n");
    }

    #[test]
    fn program_has_a_controlling_terminal() {
        // Opening /dev/tty only works for a process that has a controlling terminal.
        let pty = Pty::spawn(sh(": </dev/tty && echo has-ctty"), SIZE).expect("spawn");
        assert_eq!(read_to_close(&pty), "has-ctty\r\n");
    }

    #[test]
    fn program_sees_the_initial_size() {
        let size = WindowSize {
            cols: 100,
            rows: 30,
        };
        let pty = Pty::spawn(sh("stty size"), size).expect("spawn");
        assert_eq!(read_to_close(&pty), "30 100\r\n");
    }

    #[test]
    fn input_reaches_the_program() {
        let mut pty = Pty::spawn(sh(r#"read line; echo "got:$line""#), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        pty.write_all(b"hello\n").expect("write");
        // The terminal echoes the typed input first, then the program answers.
        let output = read_until(&mut reader, "got:hello");
        assert!(output.contains("hello\r\n"), "no echo in {output:?}");
    }

    #[test]
    fn resize_is_seen_by_the_program() {
        let mut pty = Pty::spawn(sh("read go; stty size"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        let bigger = WindowSize {
            cols: 120,
            rows: 40,
        };
        pty.resize(bigger).expect("resize");
        assert_eq!(pty.size().expect("size"), bigger);
        pty.write_all(b"\n").expect("write");
        read_until(&mut reader, "40 120");
    }

    #[test]
    fn spawning_a_missing_program_fails() {
        let error = Pty::spawn(Command::new("/nonexistent/conch-test-program"), SIZE)
            .expect_err("must fail");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn dropping_the_pty_kills_and_reaps_the_program() {
        let pty = Pty::spawn(sh("sleep 30"), SIZE).expect("spawn");
        let pid = Pid::from_raw(i32::try_from(pty.pid()).expect("pid fits")).expect("non-zero");
        assert_eq!(rustix::process::test_kill_process(pid), Ok(()));

        drop(pty);
        // Killed *and* reaped: the process ID no longer exists at all (not even as a zombie).
        assert_eq!(rustix::process::test_kill_process(pid), Err(Errno::SRCH));
    }

    /// Keeps reading the terminal's output in the background, as the app does: a shell that is
    /// exiting waits until its terminal's output has been read.
    fn keep_reading(mut reader: File) {
        std::thread::spawn(move || {
            let mut buffer = [0_u8; 1024];
            while reader.read(&mut buffer).is_ok_and(|n| n > 0) {}
        });
    }

    /// Waits up to 5 s for the foreground program to be `expected`.
    fn wait_for_program(probe: &ForegroundProbe, expected: &str) -> Option<String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut program = probe.program();
        while std::time::Instant::now() < deadline && program.as_deref() != Some(expected) {
            std::thread::sleep(std::time::Duration::from_millis(20));
            program = probe.program();
        }
        program
    }

    #[test]
    fn the_shells_folder_is_known() {
        let pty = Pty::spawn(sh("cd /usr/bin && printf READY && sleep 30"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        read_until(&mut reader, "READY");
        let probe = pty.foreground_probe().expect("probe");
        assert_eq!(
            probe.shell_folder(),
            Some(std::path::PathBuf::from("/usr/bin"))
        );
    }

    #[test]
    fn the_foreground_programs_folder_comes_first() {
        // With job control on, the subshell is the foreground job, in its own folder.
        let pty =
            Pty::spawn(sh("set -m; printf READY; (cd /usr/lib && sleep 30)"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        read_until(&mut reader, "READY");
        let probe = pty.foreground_probe().expect("probe");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut folder = probe.folder();
        while std::time::Instant::now() < deadline && folder.as_deref() != Some("/usr/lib".as_ref())
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
            folder = probe.folder();
        }
        assert_eq!(folder, Some(std::path::PathBuf::from("/usr/lib")));
        assert_ne!(
            probe.shell_folder(),
            folder,
            "the shell stayed where it was"
        );
    }

    #[test]
    fn the_host_name_is_known() {
        let name = host_name().expect("a host name");
        assert!(!name.is_empty() && !name.contains('\0'), "{name:?}");
    }

    #[test]
    fn the_foreground_program_is_reported_by_name() {
        // With job control on (`set -m`), the shell runs `sleep` as the foreground job.
        let pty = Pty::spawn(sh("printf READY; set -m; sleep 30"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        read_until(&mut reader, "READY");
        keep_reading(reader);
        let probe = pty.foreground_probe().expect("probe");
        assert_eq!(wait_for_program(&probe, "sleep").as_deref(), Some("sleep"));
    }

    #[test]
    fn a_pipeline_whose_first_command_ended_still_counts() {
        let pty = Pty::spawn(sh("printf READY; set -m; true | sleep 30"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        read_until(&mut reader, "READY");
        keep_reading(reader);
        let probe = pty.foreground_probe().expect("probe");
        assert_eq!(wait_for_program(&probe, "sleep").as_deref(), Some("sleep"));
    }

    #[test]
    fn a_program_running_as_root_counts() {
        // `su` is setuid root; it waits for a password here.
        let pty = Pty::spawn(sh("printf READY; set -m; su root"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        read_until(&mut reader, "READY");
        keep_reading(reader);
        let probe = pty.foreground_probe().expect("probe");
        assert_eq!(wait_for_program(&probe, "su").as_deref(), Some("su"));
    }

    #[test]
    fn a_shell_waiting_for_input_has_no_foreground_program() {
        let pty = Pty::spawn(sh("printf READY; read x"), SIZE).expect("spawn");
        let mut reader = pty.reader().expect("reader");
        read_until(&mut reader, "READY");
        assert_eq!(pty.foreground_probe().expect("probe").program(), None);
    }
}
