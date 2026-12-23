//! Running a program to its end: `gh`, a quota probe, a `hippius-mem` command.
//!
//! [`run`] starts the program in a process group of its own, feeds its standard input, reads
//! its output on threads of their own within a cap, and holds it to a time limit, after which
//! the whole group is killed. What the output means, and what an error says, is each
//! caller's. [`end`] is the one way a child and what it started are killed and reaped.

use std::collections::HashSet;
use std::io::{self, Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::sync::lock;

/// How long a pipe of the program's is still read once the program has exited. All it wrote
/// is in the pipe by then, so its reader ends at once, unless another process holds the
/// pipe's other end: one the program started and left running, or one Postil started on
/// another thread between making the pipe and marking it close-on-exec (macOS has no
/// `pipe2`). Waiting out the time limit for that process would turn a call that succeeded
/// into one that timed out.
const PIPE_GRACE: Duration = Duration::from_secs(1);

/// How often [`Running::finish`] looks whether the program has exited while its pipes are
/// still open.
const EXIT_POLL: Duration = Duration::from_millis(50);

/// How much of a stream is kept. The rest is read and dropped, so the program is never stuck
/// writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    /// Its first bytes, at most this many.
    Head(usize),
    /// Its last bytes, at most this many: a log, whose errors are at its end.
    Tail(usize),
}

/// The bounds of one [`run`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// How long the program has to close its output and exit.
    pub(crate) timeout: Duration,
    /// What is kept of its standard output.
    pub(crate) stdout: Keep,
    /// What is kept of its standard error; `None` gives it none to write to, so a helper left
    /// holding it is never waited for.
    pub(crate) stderr: Option<Keep>,
    /// Whether what the program left running in its group is killed once its output ended.
    /// Killed before the program is reaped, so its pid, and with it the group id, cannot have
    /// been reused; a program that exited is a zombie by then, which the kill does not change,
    /// so its exit status is kept. A program seen to have exited while a pipe was still held
    /// ([`PIPE_GRACE`]) is reaped by the look, and its group is then left alone. Without this,
    /// a program that closed its output has the rest of the time limit to exit.
    pub(crate) end_group: bool,
}

/// How a [`run`] ended.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The program, or a thread to talk to it, could not be started.
    NotStarted(io::Error),
    /// It did not close its output and exit within the limit, and was killed with its group.
    TimedOut,
    /// It exited.
    Exited(Exit),
}

/// What a program that exited left.
#[derive(Debug)]
pub(crate) struct Exit {
    /// How it exited; `None` when it could not be waited for.
    pub(crate) status: Option<ExitStatus>,
    /// What was kept of its standard output.
    pub(crate) stdout: Vec<u8>,
    /// What was kept of its standard error.
    pub(crate) stderr: Vec<u8>,
    /// Whether its standard output was longer than what was kept.
    pub(crate) cut: bool,
}

/// The process groups of the programs one owner has under way, and whether the owner closed,
/// after which a program is ended as soon as it starts. Without it a program running as its
/// window closes would outlive it: its group is its own, so the app's end does not reach it.
#[derive(Debug, Default)]
pub(crate) struct Groups {
    /// The groups of the programs started and not yet reaped.
    running: HashSet<u32>,
    /// Whether [`Groups::close`] was called.
    closed: bool,
}

impl Groups {
    /// Kills every program under way, and each one started from now on. Called with the lock
    /// held, under which a program leaves the set before it is reaped ([`Running`]), so each
    /// id here is a child not yet reaped and not reused.
    pub(crate) fn close(&mut self) {
        self.closed = true;
        for group in std::mem::take(&mut self.running) {
            kill_group(group);
        }
    }

    /// Whether [`Groups::close`] was called.
    pub(crate) const fn is_closed(&self) -> bool {
        self.closed
    }
}

/// Runs `command` to its end within `limits`, in a process group of its own. Its standard
/// input is `input`, written whole on a thread and then closed, or closed at once when there
/// is none, so it can never wait for an answer. The command's own streams are replaced; its
/// arguments, folder and environment are the caller's. A program registered in `groups` is
/// killed when its owner closes ([`Groups::close`]), and reads as ended by a signal.
pub(crate) fn run(
    command: &mut Command,
    input: Option<&[u8]>,
    limits: &Limits,
    groups: Option<&Mutex<Groups>>,
) -> Outcome {
    let (mut running, stdout, stderr) = match start(command, input, limits, groups) {
        Ok(started) => started,
        Err(error) => return Outcome::NotStarted(error),
    };
    let deadline = Instant::now() + limits.timeout;
    let Some(status) = running.finish([&stdout, &stderr], deadline, limits.end_group) else {
        drop(running.end());

        return Outcome::TimedOut;
    };

    let (stdout, cut) = stdout.take();
    let (stderr, _) = stderr.take();

    Outcome::Exited(Exit {
        status: status.ok(),
        stdout,
        stderr,
        cut,
    })
}

/// How a [`run_shell`] ended.
#[derive(Debug)]
pub(crate) enum ShellEnd {
    /// The shell, or a thread to talk to it, could not be started.
    NotStarted(io::Error),
    /// The command had not ended within the limit, and was killed with what it started.
    TimedOut,
    /// It ended.
    Ended {
        /// What it exited with; `None` when it was killed before it was done.
        code: Option<i32>,
        /// Whether a signal to its whole group ended it, as `kill 0` in it sends: `code` is then
        /// that signal's, and how the script went is not known.
        by_own_signal: bool,
        /// The end of what it printed, on either stream.
        said: Vec<u8>,
    },
}

/// What the shell of [`run_shell`] runs: the command, its output all on standard error, then what
/// it exited with on standard output, which nothing the command starts holds. Then it stays, so
/// that its group is still its own when that is killed; not for long, should nobody be left to.
/// The signals a script ends its own group with (`trap 'kill 0' EXIT`, to stop a server it started)
/// reach the shell too, and are caught, not ignored: what it starts gets their defaults back. Such
/// a signal can end the script before it exits, its own code lost: the shell, which got it as well,
/// says so after the code. It does not run the script again: one may signal its group because a
/// test failed, and a second run that passes would hide that.
const SHELL_LEADER: &str = r#"trap 'own=" own"' HUP INT TERM
own=
/bin/sh -c "$1" </dev/null >&2; echo "$?$own"; exec /bin/sleep 60"#;

/// The arguments of `/bin/sh` for [`run_shell`] to run `script`.
pub(crate) const fn shell_args(script: &str) -> [&str; 4] {
    ["-c", SHELL_LEADER, "sh", script]
}

/// Runs `command`, a `/bin/sh` with the arguments of [`shell_args`], until its script ends or
/// `timeout` is up, then kills all of its group, what the script left running included, whatever
/// the script did with its output. Of that, the last `keep` bytes are kept. `groups` is as in
/// [`run`].
pub(crate) fn run_shell(
    command: &mut Command,
    timeout: Duration,
    keep: usize,
    groups: &Mutex<Groups>,
) -> ShellEnd {
    let limits = Limits {
        timeout,
        stdout: Keep::Head(16),
        stderr: Some(Keep::Tail(keep)),
        end_group: true,
    };
    let (mut running, stdout, stderr) = match start(command, None, &limits, Some(groups)) {
        Ok(started) => started,
        Err(error) => return ShellEnd::NotStarted(error),
    };
    let deadline = Instant::now() + timeout;
    let ended = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let shut = !matches!(
            stdout.ended.recv_timeout(left.min(EXIT_POLL)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        // A whole line: a part of one could be a part of the code.
        let line = String::from_utf8_lossy(&lock(&stdout.held).bytes).into_owned();
        if let Some(code) = line.strip_suffix('\n') {
            let (code, signalled) = code
                .strip_suffix(" own")
                .map_or((code, false), |code| (code, true));
            let code = code.parse().ok();

            // 128 and the signal: HUP, INT or TERM, those the shell caught.
            break Some((code, signalled && matches!(code, Some(129 | 130 | 143))));
        }

        if shut {
            break Some((None, false));
        }

        if left.is_zero() {
            break None;
        }
    };

    drop(running.end());
    let Some((code, by_own_signal)) = ended else {
        return ShellEnd::TimedOut;
    };

    // All that wrote to it is dead, but for what left the group.
    stderr.ended.recv_timeout(PIPE_GRACE).ok();

    ShellEnd::Ended {
        code,
        by_own_signal,
        said: stderr.take().0,
    }
}

/// Starts `command` in a process group of its own, registered in `groups`, with the threads that
/// talk to it. The error is why it, or one of them, could not be started.
fn start<'a>(
    command: &mut Command,
    input: Option<&[u8]>,
    limits: &Limits,
    groups: Option<&'a Mutex<Groups>>,
) -> io::Result<(Running<'a>, PipeReader, PipeReader)> {
    let child = command
        .process_group(0)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(if limits.stderr.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()?;
    let mut running = Running { child, groups };
    if let Some(groups) = groups {
        let mut groups = lock(groups);
        if groups.closed {
            kill_group(running.child.id());
        } else {
            groups.running.insert(running.child.id());
        }
    }

    // Without a thread to feed or drain it, the program would read an empty input or be taken
    // for one that timed out: it is stopped before it does anything, and that is the error.
    match talk(&mut running.child, input, limits) {
        Ok((stdout, stderr)) => Ok((running, stdout, stderr)),
        Err(error) => {
            drop(running.end());

            Err(io::Error::other(format!(
                "could not start a thread to talk to it: {error}"
            )))
        }
    }
}

/// Kills `child` and whatever it started (its process group), and reaps it. The group is
/// killed first: until the child is reaped its pid, and with it the group id, cannot have
/// been reused. The child's own kill fails when the group's already took it, or it had
/// exited: both fine. Says how the child exited.
pub(crate) fn end(child: &mut Child) -> io::Result<ExitStatus> {
    kill_group(child.id());
    drop(child.kill());
    child.wait()
}

/// A program under way, and the set its group is registered in.
struct Running<'a> {
    /// The program.
    child: Child,
    /// Where its owner looks for the groups to kill when it closes.
    groups: Option<&'a Mutex<Groups>>,
}

impl Running<'_> {
    /// Kills the program and its group, and reaps it. Out of the set first: once reaped its
    /// id may be reused, and its owner's close must not signal whoever has it then.
    fn end(&mut self) -> io::Result<ExitStatus> {
        if let Some(groups) = self.groups {
            lock(groups).running.remove(&self.child.id());
        }
        end(&mut self.child)
    }

    /// How the program exited, if it has: reaped then, under the set's lock, and so out of the
    /// set before its owner's close can take its id for a child still there.
    fn reaped(&mut self) -> Option<io::Result<ExitStatus>> {
        let mut groups = self.groups.map(lock);
        let status = self.child.try_wait().transpose()?;

        if let Some(groups) = &mut groups {
            groups.running.remove(&self.child.id());
        }

        Some(status)
    }

    /// Waits for the program's pipes to end and for it to exit, and says how it exited (an
    /// error when it could not be waited for), or `None` when it had not by `deadline`. Once
    /// it has exited, a pipe still open gets [`PIPE_GRACE`] and is then taken as ended with
    /// what was read of it: its reader thread stays until whoever holds the pipe lets go.
    fn finish(
        &mut self,
        pipes: [&PipeReader; 2],
        deadline: Instant,
        end_group: bool,
    ) -> Option<io::Result<ExitStatus>> {
        let mut limit = deadline;
        let mut exited = None;
        for pipe in pipes {
            loop {
                let left = limit.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return exited;
                }
                match pipe.ended.recv_timeout(left.min(EXIT_POLL)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if exited.is_none() {
                            exited = self.reaped();
                            if exited.is_some() {
                                limit = deadline.min(Instant::now() + PIPE_GRACE);
                            }
                        }
                    }
                }
            }
        }

        if exited.is_some() {
            return exited;
        }

        if end_group {
            return Some(self.end());
        }

        loop {
            if let Some(status) = self.reaped() {
                return Some(status);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
    }
}

/// Starts the threads that write `input` to the program and read its output.
fn talk(
    child: &mut Child,
    input: Option<&[u8]>,
    limits: &Limits,
) -> io::Result<(PipeReader, PipeReader)> {
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        let bytes = bytes.to_vec();
        // A program that exits without reading its input says why itself.
        std::thread::Builder::new()
            .name("child-stdin".to_owned())
            .spawn(move || drop(stdin.write_all(&bytes)))?;
    }

    let stdout = read_pipe(child.stdout.take(), limits.stdout)?;
    let stderr = read_pipe(child.stderr.take(), limits.stderr.unwrap_or(Keep::Head(0)))?;

    Ok((stdout, stderr))
}

/// What has been read of a pipe so far, within its cap.
#[derive(Debug, Default)]
struct Held {
    /// The bytes kept.
    bytes: Vec<u8>,
    /// Whether there were more than are kept.
    more: bool,
}

impl Held {
    /// Takes in the next `chunk` read, keeping what `keep` says. Of the last bytes, up to
    /// twice the cap is held before the front is let go, so each byte is moved at most once.
    fn push(&mut self, chunk: &[u8], keep: Keep) {
        match keep {
            Keep::Head(max) => {
                let room = max.saturating_sub(self.bytes.len()).min(chunk.len());
                self.bytes.extend_from_slice(&chunk[..room]);
                self.more |= room < chunk.len();
            }
            Keep::Tail(max) => {
                self.bytes.extend_from_slice(chunk);
                if self.bytes.len() > max.saturating_mul(2) {
                    self.bytes.drain(..self.bytes.len() - max);
                    self.more = true;
                }
            }
        }
    }

    /// The bytes kept, within what `keep` allows, and whether there were more.
    fn take(&mut self, keep: Keep) -> (Vec<u8>, bool) {
        let (Keep::Head(max) | Keep::Tail(max)) = keep;
        let mut bytes = std::mem::take(&mut self.bytes);
        if bytes.len() > max {
            bytes.drain(..bytes.len() - max);
            self.more = true;
        }

        (bytes, self.more)
    }
}

/// A pipe of the program's being read on a thread of its own ([`read_pipe`]).
#[derive(Debug)]
struct PipeReader {
    /// What the thread has read so far. A poisoned lock is taken as it is: what was read
    /// before a panic is still the program's output.
    held: Arc<Mutex<Held>>,
    /// What is kept of it.
    keep: Keep,
    /// Hung up on when the pipe ended: nothing is ever sent.
    ended: mpsc::Receiver<()>,
}

impl PipeReader {
    /// What was read, and whether there was more than is kept.
    fn take(&self) -> (Vec<u8>, bool) {
        lock(&self.held).take(self.keep)
    }
}

/// Reads `pipe` to its end on a thread of its own, keeping of it what `keep` says, so a
/// program that fills one stream's pipe while the other is read does not block. No pipe reads
/// as one that ended with nothing.
///
/// # Errors
///
/// When the thread cannot be started.
fn read_pipe(pipe: Option<impl Read + Send + 'static>, keep: Keep) -> io::Result<PipeReader> {
    let held = Arc::new(Mutex::new(Held::default()));
    let (tx, ended) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        let held = Arc::clone(&held);
        std::thread::Builder::new()
            .name("child-output".to_owned())
            .spawn(move || {
                read_into(&mut pipe, &held, keep);
                drop(tx);
            })?;
    }

    Ok(PipeReader { held, keep, ended })
}

/// Reads `pipe` to its end into `held`, which keeps of it what `keep` says. An interrupted
/// read is asked again; any other error ends the output there.
fn read_into(pipe: &mut impl Read, held: &Mutex<Held>, keep: Keep) {
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => lock(held).push(&chunk[..n], keep),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// Kills every process in the group `leader` leads: the child and whatever it left
/// running in it, such as a command a shell's start-up file began that hung (the shell is
/// killed at its timeout, and the command would run on). A process
/// that left the group (`setsid`, as daemons do) is out of reach. The leader is not reaped
/// until after this call, so its pid, and with it the group id, cannot have been reused.
///
/// Returns without signalling when `leader` cannot be a child's process group: `0` would
/// signal this process's own group, `1` every process the user owns, and values past
/// `i32::MAX` overflow `pid_t`.
///
/// `/bin/kill` with a negative id signals the group; it fails when the group is already
/// gone, which is fine. Run as a command because signalling a group from Rust needs `libc`
/// and `unsafe`.
pub(crate) fn kill_group(leader: u32) {
    let Some(target) = group_target(leader) else {
        return;
    };
    let killed = Command::new("/bin/kill")
        .args(["-KILL", "--", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    drop(killed);
}

/// Formats the negative process-group argument for `/bin/kill`, or returns `None` when
/// `leader` cannot be a child's process group: `0` would signal this process's own group, `1`
/// every process the user owns, and values past `i32::MAX` overflow `pid_t`.
fn group_target(leader: u32) -> Option<String> {
    if leader <= 1 || i32::try_from(leader).is_err() {
        return None;
    }
    Some(format!("-{leader}"))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};

    use super::*;

    /// How `script` ended under [`run_shell`], within `timeout`.
    fn shell(script: &str, timeout: Duration) -> ShellEnd {
        run_shell(
            Command::new("/bin/sh").args(shell_args(script)),
            timeout,
            64,
            &Mutex::default(),
        )
    }

    /// Whether process `pid` still runs.
    fn alive(pid: &str) -> bool {
        Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn a_shell_s_script_tells_its_code_and_the_end_of_both_its_streams() {
        let cases = [
            ("echo out; echo err >&2; exit 3", Some(3), "out\nerr\n"),
            ("printf 0", Some(0), "0"),
            // Its own output shut, it still runs to its end.
            ("exec >/dev/null 2>&1; sleep 0.3; exit 4", Some(4), ""),
            ("kill -KILL 0", None, ""),
            ("kill -KILL $$", Some(137), ""),
        ];
        for (script, wants, prints) in cases {
            let ShellEnd::Ended { code, said, .. } = shell(script, Duration::from_secs(20)) else {
                panic!("{script} did not end");
            };
            assert_eq!(code, wants, "{script}");
            if wants != Some(137) {
                assert_eq!(String::from_utf8_lossy(&said), prints, "{script}");
            }
        }
    }

    /// A test script that ends its own group as it exits, to stop what it started, still tells its
    /// code, and what it runs still ends by those signals.
    #[test]
    fn a_shell_s_script_that_ends_its_group_still_tells_its_code() {
        let dir = crate::testing::TempDir::new("child-shell-group");
        let file = dir.path().join("test.sh");
        for (exits, wants) in [(0, Some(0)), (3, Some(3))] {
            let script = format!("trap 'kill 0' EXIT\nsleep 60 &\nexit {exits}\n");
            std::fs::write(&file, script).unwrap();

            // Its code is now and then lost to the signal, which is then told: not five times.
            let told = (0..5).any(|_| {
                let ended = shell(
                    &format!("/bin/sh '{}'", file.display()),
                    Duration::from_secs(20),
                );
                let ShellEnd::Ended {
                    code,
                    by_own_signal,
                    ..
                } = ended
                else {
                    panic!("{ended:?}");
                };
                assert!(code == wants || by_own_signal, "{code:?}");

                code == wants
            });
            assert!(told, "{wants:?}");
        }

        let ended = shell("sh -c 'kill -TERM $$'", Duration::from_secs(20));
        assert!(matches!(
            ended,
            ShellEnd::Ended {
                code: Some(143),
                ..
            }
        ));
    }

    /// A signal a script sends its own group can end it before it tells its code: that is told
    /// apart from every other end.
    #[test]
    fn a_shell_s_script_ended_by_its_own_group_s_signal_is_told_apart() {
        let cases = [
            ("kill 0; sleep 20", 143, true),
            ("kill -HUP 0; sleep 20", 129, true),
            ("kill -TERM $$", 143, false),
            ("exit 143", 143, false),
            ("trap : TERM; kill 0; exit 4", 4, false),
            ("exit 1", 1, false),
        ];
        for (script, wants, own) in cases {
            let ended = shell(script, Duration::from_secs(20));
            assert!(
                matches!(ended, ShellEnd::Ended { code: Some(code), by_own_signal, .. }
                    if code == wants && by_own_signal == own),
                "{script}: {ended:?}"
            );
        }
    }

    #[test]
    fn what_a_shell_s_script_leaves_running_is_killed_whether_it_ends_or_not() {
        let dir = crate::testing::TempDir::new("child-shell-left");
        let pid = dir.path().join("pid");
        // It holds the script's output open, as a server a test run starts does.
        let leaves = format!("sleep 60 & echo $! > '{}'", pid.display());

        let ended = shell(&leaves, Duration::from_secs(20));
        assert!(matches!(ended, ShellEnd::Ended { code: Some(0), .. }));
        let left = std::fs::read_to_string(&pid).unwrap();

        let stopped = shell(&format!("{leaves}; sleep 60"), Duration::from_millis(500));
        assert!(matches!(stopped, ShellEnd::TimedOut));
        let also = std::fs::read_to_string(&pid).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(&left) || alive(&also) {
            assert!(Instant::now() < deadline, "{left} or {also} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Kills and reaps a spawned test process (and optional grandchild) even if the test panics.
    struct ChildCleanup {
        child: std::process::Child,
        grandchild: Option<u32>,
    }

    impl Drop for ChildCleanup {
        fn drop(&mut self) {
            if let Some(pid) = self.grandchild {
                drop(
                    Command::new("/bin/kill")
                        .args(["-KILL", "--", &pid.to_string()])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status(),
                );
            }
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }

    #[test]
    fn group_target_rejects_invalid_leaders_and_formats_valid_ones() {
        let max_pid = u32::try_from(i32::MAX).unwrap();

        assert_eq!(group_target(0), None);
        assert_eq!(group_target(1), None);
        assert_eq!(group_target(max_pid + 1), None);
        assert_eq!(group_target(u32::MAX), None);

        assert_eq!(group_target(2).as_deref(), Some("-2"));
        assert_eq!(group_target(max_pid).as_deref(), Some("-2147483647"));
    }

    #[test]
    fn kill_group_ends_a_child_and_its_descendants_in_its_group() {
        let mut guard = ChildCleanup {
            child: Command::new("/bin/sh")
                .process_group(0)
                .args(["-c", "/bin/sleep 30 >/dev/null 2>&1 & echo $!; wait"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
            grandchild: None,
        };
        let mut pid_line = String::new();
        BufReader::new(guard.child.stdout.take().unwrap())
            .read_line(&mut pid_line)
            .unwrap();

        let grandchild_pid: u32 = pid_line
            .trim()
            .parse()
            .expect("shell must print numeric grandchild pid");
        guard.grandchild = Some(grandchild_pid);

        kill_group(guard.child.id());

        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = guard.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "group leader did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(!status.success(), "killed group leader must not succeed");

        let alive = || {
            Command::new("/bin/kill")
                .args(["-0", &grandchild_pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        while alive() {
            assert!(Instant::now() < deadline, "grandchild still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_tail_read_keeps_the_last_bytes_and_says_whether_there_were_more() {
        /// Answers each read with the next of its results, then the end.
        struct Reads(Vec<io::Result<Vec<u8>>>);
        impl Read for Reads {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }

                let bytes = self.0.remove(0)?;
                buf[..bytes.len()].copy_from_slice(&bytes);

                Ok(bytes.len())
            }
        }
        /// The last `max` bytes of `pipe`, read to its end, and whether there were more.
        fn read_tail(pipe: &mut impl Read, max: usize) -> (Vec<u8>, bool) {
            let held = Mutex::default();
            read_into(pipe, &held, Keep::Tail(max));
            lock(&held).take(Keep::Tail(max))
        }

        let (short, more) = read_tail(&mut &b"abc"[..], 10);
        assert_eq!((short.as_slice(), more), (&b"abc"[..], false));

        let (exact, more) = read_tail(&mut &b"0123456789"[..], 10);
        assert_eq!((exact.as_slice(), more), (&b"0123456789"[..], false));

        let (tail, more) = read_tail(&mut &b"0123456789abc"[..], 10);
        assert_eq!((tail.as_slice(), more), (&b"3456789abc"[..], true));

        // Read seven bytes at a time, 700 in all: the front is let go as it reads, so no more
        // than twice the tail and a read is ever held.
        let mut sevens = Reads((0..100u8).map(|n| Ok(vec![n; 7])).collect());
        let (tail, more) = read_tail(&mut sevens, 10);
        assert_eq!(tail, [[98; 3].as_slice(), &[99; 7]].concat());
        assert!(more);
        assert!(tail.capacity() < 100, "{}", tail.capacity());

        // An interrupted read is asked again; any other error ends the output there.
        let mut reads = Reads(vec![
            Err(io::ErrorKind::Interrupted.into()),
            Ok(b"ab".to_vec()),
            Err(io::ErrorKind::BrokenPipe.into()),
            Ok(b"cd".to_vec()),
        ]);
        assert_eq!(read_tail(&mut reads, 10), (b"ab".to_vec(), false));
    }
}
