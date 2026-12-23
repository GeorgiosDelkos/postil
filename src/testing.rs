//! Helpers the unit tests of several modules share.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// An empty directory in the temporary directory, removed on drop. A leftover of the same
/// name, from a process with a reused pid, is removed first, and those of test processes that
/// are gone once a process ([`sweep_leftovers`]).
#[derive(Debug)]
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    /// `name` must differ between tests: they run in parallel in one process.
    pub(crate) fn new(name: &str) -> Self {
        sweep_leftovers();

        let dir = std::env::temp_dir().join(format!("postil-{}-tmp-{name}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).expect("the temporary directory is writable");

        Self(dir)
    }

    /// As [`TempDir::new`], but in the build folder: a sandbox leaves the temporary folders open.
    /// `None` when the build folder is in one of those itself. It may be inside Postil's own
    /// checkout, so a test runs `git init` there before any other git.
    #[cfg(target_os = "macos")]
    pub(crate) fn outside_temporary_folders(name: &str) -> Option<Self> {
        let program = std::env::current_exe().and_then(fs::canonicalize).unwrap();
        if ["/private/tmp", "/private/var/folders"]
            .iter()
            .any(|open| program.starts_with(open))
        {
            return None;
        }

        let dir = program.with_file_name(format!("postil-{}-tmp-{name}", std::process::id()));
        drop(fs::remove_dir_all(&dir));
        fs::create_dir_all(&dir).expect("the build folder is writable");

        Some(Self(dir))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Best effort: a leftover directory in the temporary directory fails no test.
        drop(fs::remove_dir_all(&self.0));
    }
}

/// Removes, once a process and on a thread of its own, what the tests of processes that are
/// gone left in the temporary directory: each entry named as a test names one
/// ([`leftover_pid`]: `postil-<pid>-<name>`, the fake agent's
/// `postil-<pid>-fake-sessions-<hash>.json`, and older names such as `postil-run-across-<pid>`
/// and `postil-quota-<pid>-<seq>`) whose pid is no running process's, and that was not changed
/// in the last hour (issue #371). A drop guard cannot remove all: a test process killed or
/// ended by a panic in another thread drops nothing, and a run's thread still at work after its
/// test returned writes the repository's `.git/postil` again after the drop. The hour keeps a
/// running process's entries should `ps` not list it (a sandbox that shows a process only its
/// own children); nothing is removed when the running processes cannot be listed.
pub(crate) fn sweep_leftovers() {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    SWEPT.call_once(|| {
        // Not waited for: the first sweep after many runs takes seconds, and what it does not
        // finish before the process ends, the next process's sweep does.
        let sweep = thread::Builder::new().name("sweep-temp".to_owned());
        drop(sweep.spawn(|| {
            if let Some(running) = running_pids() {
                remove_leftovers(&std::env::temp_dir(), &running);
            }
        }));
    });
}

/// Removes from `dir` what [`sweep_leftovers`] removes, the processes `running` running.
fn remove_leftovers(dir: &Path, running: &std::collections::HashSet<u32>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };

        // The fake agent's sessions of before they were named for their test process.
        let unowned = name.starts_with("postil-fake-sessions-");
        let gone = leftover_pid(name).is_some_and(|pid| !running.contains(&pid));
        let settled = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > LEFTOVER_AGE));
        if !(unowned || gone) || !settled {
            continue;
        }

        // A link is removed, never what it points at.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            drop(fs::remove_dir_all(entry.path()));
        } else {
            drop(fs::remove_file(entry.path()));
        }
    }
}

/// How long a leftover stays unchanged before [`sweep_leftovers`] removes it.
const LEFTOVER_AGE: Duration = Duration::from_hours(1);

/// The pid in the name of an entry a test made in the temporary directory; `None` for any other
/// name, which the sweep leaves alone (a date, a version, another program's `postil-` folder).
/// Two shapes are a test's: `postil-<pid>-<name>`, whose name does not start with a digit
/// (`postil-2026-12-21.log` is not one), and the older `postil-<kind>-…`, of the kinds tests
/// named so, whose pid is the first part of digits alone. A pid has at most seven digits.
fn leftover_pid(name: &str) -> Option<u32> {
    let pid = |part: &str| {
        (!part.is_empty() && part.len() <= 7 && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };

    let rest = name.strip_prefix("postil-")?;
    let (first, after) = rest.split_once('-')?;
    if let Some(pid) = pid(first) {
        return after
            .bytes()
            .next()
            .is_some_and(|byte| !byte.is_ascii_digit())
            .then_some(pid);
    }

    if !LEFTOVER_KINDS.contains(&first) {
        return None;
    }

    after.split('-').find_map(pid)
}

/// The kinds of the older names tests gave their entries, `postil-<kind>-…` with the pid
/// further on: the run-log tests', the notes tests', the CLI and window tests', and the model
/// and quota probes' that tests start.
const LEFTOVER_KINDS: [&str; 6] = ["run", "notes", "cli", "window", "models", "quota"];

/// The pids of the running processes, this one's among them; `None` when `ps` fails.
fn running_pids() -> Option<std::collections::HashSet<u32>> {
    let output = Command::new("ps")
        .args(["-A", "-o", "pid="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let mut pids: std::collections::HashSet<u32> = String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|pid| pid.parse().ok())
        .collect();
    pids.insert(std::process::id());

    Some(pids)
}

/// Makes a named pipe at `path`, through which a process the test starts tells it something
/// happened: the test's read ends when the process has written and closed the pipe. A stub
/// script writes it with [`signal_in_stub`], or waits at it with [`wait_in_stub`], never with a
/// bare `echo` or `cat`, which would wait for good once the test process is gone.
pub(crate) fn make_fifo(path: &Path) {
    let made = Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo runs");
    assert!(made.success(), "mkfifo {}", path.display());
}

/// Reads the named pipe at `path` until its writer closes it, and returns what it wrote.
///
/// # Panics
///
/// When no writer has written and closed the pipe within `wait`.
pub(crate) fn read_fifo(path: &Path, wait: Duration) -> String {
    let (sender, receiver) = mpsc::channel();
    let fifo = path.to_owned();
    // Opening a pipe blocks until a writer opens it, so the read runs on a thread of its own
    // and the wait is bounded here. A read still blocked after a timeout ends with the test
    // process.
    thread::spawn(move || drop(sender.send(fs::read_to_string(fifo))));

    receiver
        .recv_timeout(wait)
        .unwrap_or_else(|_| panic!("nothing wrote {} in {wait:?}", path.display()))
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// Shell text, for a stub script a test writes, that writes `text` into the named pipe at
/// `fifo`, as `echo text > fifo` does: the test's [`read_fifo`] learns from it that the stub got
/// there. The stub gives up, and exits, when this test process is gone or after
/// [`STUB_PATIENCE_SECS`] ([`bounded_in_stub`]).
pub(crate) fn signal_in_stub(fifo: &Path, text: &str) -> String {
    bounded_in_stub(
        &format!("echo {text} > {}", fifo.display()),
        std::process::id(),
    )
}

/// Shell text, for a stub script a test writes, that waits until the test writes the named pipe
/// at `fifo` and closes it, a gate the test opens when it is ready. The stub gives up, and
/// exits, when this test process is gone or after [`STUB_PATIENCE_SECS`] ([`bounded_in_stub`]).
pub(crate) fn wait_in_stub(fifo: &Path) -> String {
    bounded_in_stub(
        &format!("/bin/cat {} > /dev/null", fifo.display()),
        std::process::id(),
    )
}

/// Shell text, for a stub script a test writes, that waits while the shell test `condition`
/// holds, such as `[ -f "$dir/hold" ]` for a file the test removes when it is ready, asking
/// again every 20 ms. The stub gives up, and exits, when this test process is gone or after
/// [`STUB_PATIENCE_SECS`]: the test's temporary folder outlives a killed test process, and a
/// stub waiting on a file in it would wait for good (issue #409).
pub(crate) fn wait_while_in_stub(condition: &str) -> String {
    wait_while_for(condition, std::process::id())
}

/// [`wait_while_in_stub`] for the test process `test`.
fn wait_while_for(condition: &str, test: u32) -> String {
    let ticks = STUB_PATIENCE_SECS * 50;
    format!(
        "postil_n=0; while {condition}; do \
         if [ $postil_n -ge {ticks} ] || ! kill -0 {test} 2> /dev/null; then exit 1; fi; \
         /bin/sleep 0.02; postil_n=$((postil_n + 1)); done"
    )
}

/// How long a stub waits for its test at most: a minute, far longer than any test waits for it.
const STUB_PATIENCE_SECS: u32 = 60;

/// Shell text that runs `operation`, an open of a named pipe that blocks until the test opens
/// the other end, in the background, with a watcher that kills it once this test process is
/// gone or after [`STUB_PATIENCE_SECS`]; the stub exits then. Waiting itself, a stub killed with
/// its test process would wait for good (issue #409): Postil kills a stub's process group when
/// it is done with it, but a test process killed (Ctrl-C, a timeout) kills nothing, and the
/// stub, never reading its standard input again, never sees it end. `test` is the test
/// process's pid: the script is written by the test that starts it. The watcher holds none of the
/// stub's output open, and the stub goes on as soon as the pipe opens. Both are stopped with
/// SIGPIPE, the one signal bash, which is macOS's `/bin/sh`, does not report a background job
/// killed by on the stub's standard error ("Terminated: 15"); a `trap` in the watcher would come
/// too late when it is stopped right after it started.
fn bounded_in_stub(operation: &str, test: u32) -> String {
    let ticks = STUB_PATIENCE_SECS * 10;
    format!(
        "{{ {operation} & postil_op=$!; \
         ( n=0; while [ $n -lt {ticks} ] && kill -0 {test} 2> /dev/null; do /bin/sleep 0.1; \
         n=$((n + 1)); done; kill -PIPE $postil_op ) < /dev/null > /dev/null 2>&1 & \
         postil_watch=$!; wait $postil_op; postil_done=$?; kill -PIPE $postil_watch 2> /dev/null; \
         [ $postil_done -eq 0 ] || exit 1; }}"
    )
}

/// Whether the tests run as root, which file modes do not stop: a test that relies on a mode
/// to make a write fail skips itself then, saying so.
pub(crate) fn skip_as_root() -> bool {
    let id = Command::new("id").arg("-u").output().expect("id runs");
    let root = String::from_utf8_lossy(&id.stdout).trim() == "0";
    if root {
        eprintln!("skipped: running as root, which file modes do not stop");
    }

    root
}

/// Locks `file`, asking again for a while if it is held: a lock the code under test let go of
/// may still be held by a child another test forked meanwhile, until that child execs.
pub(crate) fn lock_when_free(file: &std::fs::File) {
    for _ in 0..200 {
        match file.try_lock() {
            Ok(()) => return,
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => panic!("{error}"),
        }
    }
    panic!("the lock stayed held for 2 seconds");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shells a stub may run under that are installed: macOS's `/bin/sh` is bash.
    fn shells() -> Vec<&'static str> {
        ["/bin/sh", "/bin/bash", "/bin/dash"]
            .into_iter()
            .filter(|shell| Path::new(shell).exists())
            .collect()
    }

    /// A pid no process has: a child's, once it was reaped.
    fn gone_pid() -> u32 {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();
        child.id()
    }

    /// Runs `script` under `shell`, and returns its exit code, standard output and standard
    /// error once it ends.
    fn run_stub(shell: &str, script: &str) -> (Option<i32>, String, String) {
        let output = Command::new(shell).args(["-c", script]).output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// A stub goes on once its test signalled and opened the gate, and says nothing on standard
    /// error: bash reports a killed background job at the next program it runs.
    #[test]
    fn a_stub_goes_on_past_its_signal_and_gate_quietly() {
        let dir = TempDir::new("testing-stub-gate");
        for shell in shells() {
            let entered = dir.path().join("entered");
            let gate = dir.path().join("gate");
            make_fifo(&entered);
            make_fifo(&gate);

            let script = format!(
                "{}; {}; /usr/bin/true; echo went on",
                signal_in_stub(&entered, "in"),
                wait_in_stub(&gate)
            );
            let stub = thread::spawn({
                let shell = shell.to_owned();
                move || run_stub(&shell, &script)
            });
            assert_eq!(read_fifo(&entered, Duration::from_secs(20)), "in\n");
            fs::write(&gate, "go").unwrap();

            let (code, stdout, stderr) = stub.join().unwrap();
            assert_eq!(
                (code, stdout.as_str(), stderr.as_str()),
                (Some(0), "went on\n", ""),
                "{shell}"
            );

            fs::remove_file(&entered).unwrap();
            fs::remove_file(&gate).unwrap();
        }
    }

    /// A stub whose test process is gone gives up at a pipe no one opens, and exits, quietly.
    #[test]
    fn a_stub_whose_test_is_gone_gives_up_at_its_gate() {
        let dir = TempDir::new("testing-stub-gone");
        let gate = dir.path().join("gate");
        make_fifo(&gate);

        let gone = gone_pid();
        let wait = bounded_in_stub(&format!("/bin/cat {} > /dev/null", gate.display()), gone);
        let started = std::time::Instant::now();
        for shell in shells() {
            let (code, stdout, stderr) = run_stub(shell, &format!("{wait}; echo went on"));
            assert_eq!(
                (code, stdout.as_str(), stderr.as_str()),
                (Some(1), "", ""),
                "{shell}"
            );
        }

        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }

    /// A stub waits while its file is there and goes on once it is gone; with its test process
    /// gone, it gives up and exits.
    #[test]
    fn a_stub_waits_while_a_file_is_there_unless_its_test_is_gone() {
        let dir = TempDir::new("testing-stub-hold");
        let hold = dir.path().join("hold");
        let condition = format!("[ -f {} ]", hold.display());
        for shell in shells() {
            fs::write(&hold, "").unwrap();
            let script = format!("{}; echo went on", wait_while_in_stub(&condition));
            let stub = thread::spawn({
                let shell = shell.to_owned();
                move || run_stub(&shell, &script)
            });
            thread::sleep(Duration::from_millis(100));
            assert!(!stub.is_finished(), "{shell} waits while the file is there");

            fs::remove_file(&hold).unwrap();
            let (code, stdout, stderr) = stub.join().unwrap();
            assert_eq!(
                (code, stdout.as_str(), stderr.as_str()),
                (Some(0), "went on\n", ""),
                "{shell}"
            );
        }

        fs::write(&hold, "").unwrap();
        let script = format!("{}; echo went on", wait_while_for(&condition, gone_pid()));
        for shell in shells() {
            let (code, stdout, _) = run_stub(shell, &script);
            assert_eq!((code, stdout.as_str()), (Some(1), ""), "{shell}");
        }
    }

    #[test]
    fn a_leftover_s_pid_is_read_only_from_a_name_a_test_gives() {
        assert_eq!(leftover_pid("postil-123-lane-discard"), Some(123));
        assert_eq!(leftover_pid("postil-123-tmp-run-across"), Some(123));
        assert_eq!(leftover_pid("postil-123-e2e-1"), Some(123));
        assert_eq!(leftover_pid("postil-run-across-4567"), Some(4567));
        assert_eq!(leftover_pid("postil-run-refusal-past-failed-89"), Some(89));
        assert_eq!(leftover_pid("postil-quota-12005-2"), Some(12005));
        assert_eq!(leftover_pid("postil-cli-10595-3-config"), Some(10595));
        assert_eq!(leftover_pid("postil-window-repo-77"), Some(77));
        assert_eq!(leftover_pid("postil-notes-12-bytes"), Some(12));

        // Not a test's, or no pid in it.
        assert_eq!(leftover_pid("main-00015c"), None);
        assert_eq!(leftover_pid("postil-42-fake-sessions-0a1b.json"), Some(42));
        assert_eq!(leftover_pid("postil-fake-sessions-0a1b.json"), None);
        assert_eq!(leftover_pid("postil-no-such-folder"), None);
        assert_eq!(leftover_pid("postil-12345678-x"), None);
        assert_eq!(leftover_pid("other-123-x"), None);

        // Another program's, or the engineer's, `postil-` entry with digits in its name.
        assert_eq!(leftover_pid("postil-2026-12-21.log"), None);
        assert_eq!(leftover_pid("postil-backup-2024"), None);
        assert_eq!(leftover_pid("postil-v1-2-3"), None);
        assert_eq!(leftover_pid("postil-123"), None);
        assert_eq!(leftover_pid("postil-123-"), None);
        assert_eq!(leftover_pid("postil-models-77-0"), Some(77));
    }

    /// What a test process that is gone left, unchanged for an hour, is removed; what a
    /// running one made, what changed lately, and what no test made are kept.
    #[test]
    fn leftovers_of_gone_processes_are_removed_and_nothing_else() {
        let temp = TempDir::new("sweep");
        let dir = temp.path();
        let old = std::time::SystemTime::now() - LEFTOVER_AGE - Duration::from_secs(60);
        let make = |name: &str, folder: bool, settled: bool| {
            let path = dir.join(name);
            if folder {
                fs::create_dir_all(path.join(".git/postil")).unwrap();
            } else {
                fs::write(&path, "{}").unwrap();
            }
            if settled {
                let file = fs::File::open(&path).unwrap();
                file.set_modified(old).unwrap();
            }
        };
        make("postil-11-lane-discard", true, true);
        make("postil-run-across-11", true, true);
        make("postil-11-fake-sessions-ab.json", false, true);
        make("postil-fake-sessions-cd.json", false, true);
        make("postil-22-lane-discard", true, true);
        make("postil-11-lately", true, false);
        make("main-00015c", true, true);
        make("postil-no-pid", true, true);
        make("postil-backup-11", true, true);

        // A link of a gone process's name, made now: kept, as what it points at.
        let target = dir.join("kept-target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("a"), "a").unwrap();
        std::os::unix::fs::symlink(&target, dir.join("postil-11-link")).unwrap();

        remove_leftovers(dir, &std::collections::HashSet::from([22]));

        let mut left: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "kept-target",
                "main-00015c",
                "postil-11-lately",
                "postil-11-link",
                "postil-22-lane-discard",
                "postil-backup-11",
                "postil-no-pid",
            ]
        );
        assert!(target.join("a").is_file());
    }

    #[test]
    fn this_process_is_among_the_running_ones() {
        let running = running_pids().expect("ps runs");
        assert!(running.contains(&std::process::id()));
        assert!(running.contains(&1), "launchd runs");
    }
}
