//! Starting child processes one at a time in a multithreaded process.
//!
//! A child started with fork holds a copy of every descriptor its parent
//! had open until it execs, and on macOS a pipe's close-on-exec flag is
//! set only after the pipe is made. So a child one thread forks while
//! another thread is starting a child with pipes can hold that child's
//! pipe ends open: briefly, until it execs, or for its whole life if the
//! fork came before the flag was set. Whoever reads the pipe then sees no
//! end of file after the child exits.
//!
//! Every child started through this module is started under one lock, and
//! [`Command::spawn`] returns only once the child has exec'd, so no child
//! started here holds the pipes [`Command`] made for another. A process
//! must start all its children here for that to hold. Descriptors made
//! elsewhere while a child starts, such as sockets, may still be inherited,
//! unless they are made in [`between`].
//!
//! On Windows, a console program started by a process without a console
//! gets a new one, in a window that opens on the screen and takes focus.
//! chasmd, the shim and the app can all run without a console, so [`spawn`]
//! gives their children one that has no window. A process that has a
//! console shares it, so a child of the CLI can still prompt and be
//! interrupted from the terminal.

use std::io;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

/// A parent's pipe handles can be inheritable even when a command redirects
/// all three streams. If chasmd inherits the pipes of `chasm ctl upgrade`,
/// the updater never sees EOF after the CLI exits. Command duplicates the
/// handles it explicitly passes to children.
#[cfg(windows)]
pub(crate) fn isolate_stdio() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };

    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            // SAFETY: These are borrowed process handles. Only change the
            // inheritance flag, leaving ownership and access unchanged.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Escape a parent's job when it allows breakaway. A restrictive job
/// can deny that flag even when ordinary child creation is allowed.
#[cfg(windows)]
pub fn detached(cmd: &mut Command) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
    };
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    match start(cmd) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            crate::os::detach(cmd);
            start(cmd)
        }
        result => result,
    }
}

/// Clear the inherited signal mask in the child before exec. A parent
/// that blocks stop signals for a signal thread can use this to let
/// those signals reach the child.
#[cfg(windows)]
pub fn reset_signal_mask(_: &mut Command) {}
#[cfg(unix)]
pub fn reset_signal_mask(cmd: &mut Command) {
    // SAFETY: The callback captures nothing and calls only the
    // async-signal-safe sigemptyset and sigprocmask.
    unsafe {
        cmd.pre_exec(|| {
            let mut none = std::mem::zeroed::<libc::sigset_t>();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
}

/// [`Command::spawn`], with no other child of this process starting
/// meanwhile. On Windows this replaces `cmd`'s creation flags; a child that
/// needs its own starts with `spawn_with_flags`.
pub fn spawn(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(console_flags());
    }
    start(cmd)
}

/// [`spawn`] with `flags` besides those that keep a console window from
/// opening. They can't include `DETACHED_PROCESS` or `CREATE_NEW_CONSOLE`,
/// with which Windows ignores `CREATE_NO_WINDOW`.
#[cfg(windows)]
pub fn spawn_with_flags(cmd: &mut Command, flags: u32) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(flags | console_flags());
    start(cmd)
}

#[cfg(windows)]
fn console_flags() -> u32 {
    use windows_sys::Win32::System::{Console::GetConsoleCP, Threading::CREATE_NO_WINDOW};
    // SAFETY: the call takes no arguments. It fails with 0 in a process
    // that has no console.
    if unsafe { GetConsoleCP() } == 0 {
        CREATE_NO_WINDOW
    } else {
        0
    }
}

#[allow(clippy::disallowed_methods)]
fn start(cmd: &mut Command) -> io::Result<Child> {
    // A panic while it was held leaves nothing half done.
    let _only = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cmd.spawn()
}

/// Runs `open` while no child is starting. A child can't inherit a
/// descriptor that `open` makes and marks close-on-exec, as the standard
/// library does. `open` must be quick and start no child.
pub fn between<T>(open: impl FnOnce() -> T) -> T {
    let _only = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    open()
}

/// [`Command::output`], started as [`spawn`] starts a child: stdin is
/// `/dev/null`, and stdout and stderr are captured, whatever `cmd` set.
pub fn output(cmd: &mut Command) -> io::Result<Output> {
    spawn(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?
    .wait_with_output()
}

/// [`Command::status`], started as [`spawn`] starts a child.
pub fn status(cmd: &mut Command) -> io::Result<ExitStatus> {
    spawn(cmd)?.wait()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Console::{GetConsoleCP, GetConsoleWindow};

    const ROLE: &str = "CHASM_TEST_CONSOLE_ROLE";
    const REPORT: &str = "CHASM_TEST_CONSOLE_REPORT";

    fn this_test(role: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "--nocapture"])
            .arg("spawn::tests::children_of_a_process_without_a_console_open_no_window")
            .env(ROLE, role)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Runs itself as a process without a console, as chasmd is, which
    /// starts the child that reports on its console.
    #[test]
    fn children_of_a_process_without_a_console_open_no_window() {
        match std::env::var(ROLE).as_deref() {
            Ok("child") => {
                // SAFETY: neither call takes arguments.
                let (console, window) =
                    unsafe { (GetConsoleCP() != 0, !GetConsoleWindow().is_null()) };
                let report = format!("console={console} window={window}");
                std::fs::write(std::env::var_os(REPORT).unwrap(), report).unwrap();
            }
            Ok("parent") => {
                // SAFETY: the call takes no arguments.
                assert_eq!(unsafe { GetConsoleCP() }, 0, "the parent has a console");
                assert!(status(&mut this_test("child")).unwrap().success());
            }
            _ => {
                let tmp = tempfile::tempdir().unwrap();
                let report = tmp.path().join("report");
                let mut parent = this_test("parent");
                parent.env(REPORT, &report);
                assert!(detached(&mut parent).unwrap().wait().unwrap().success());
                let report = std::fs::read_to_string(report).unwrap();
                assert_eq!(report, "console=true window=false");
            }
        }
    }
}
