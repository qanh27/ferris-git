//! `GitCommand`: the only code that spawns `git`.
//!
//! Every CLI call gets the same binary and `PATH` ([`GitEnv`]), the same
//! environment (no terminal prompts, C locale, no inherited `GIT_DIR`), and
//! the same `-c` flags. stderr is streamed line by line (progress lines end in
//! `\r`), stdin can be fed, and a [`CancelToken`] kills git and everything it
//! started. A non-zero exit is not an error here: the caller hands the
//! [`Output`] to the error classifier.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use ferris_core::{GitError, Result};

use crate::GitEnv;

/// Flags passed before every subcommand, so output is plain and paths are not
/// C-quoted.
const STANDARD_FLAGS: &[&str] = &["-c", "color.ui=false", "-c", "core.quotePath=false"];

/// Inherited variables that would point git at another repository or index.
const CLEARED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_COMMON_DIR",
    // Config from the environment (a terminal's `GIT_CONFIG_COUNT` pairs, a
    // `GIT_CONFIG` file) would apply to every repository we open.
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    // Git refuses any of these alongside --literal-pathspecs, which stage,
    // discard, blame and file history pass: every one would fail.
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// How often a running command checks for cancellation and exit.
const POLL: Duration = Duration::from_millis(10);
/// How long to wait for git's pipes to close after it exits. A hook that
/// starts something in the background (`server &`) hands it the pipes, which
/// then stay open as long as it runs; git's own output is in by then.
const PIPE_GRACE: Duration = Duration::from_millis(500);

/// Shared flag that stops a running command. Cloning shares the flag.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// The same token (a clone of it), not just one in the same state.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// One git invocation.
#[derive(Default)]
pub struct Request<'a> {
    pub args: Vec<OsString>,
    /// Written to git's stdin, which is then closed. `None` gives an empty stdin.
    pub stdin: Option<Vec<u8>>,
    pub cancel: Option<&'a CancelToken>,
    /// Called on the calling thread for each stderr line, without its `\n` or `\r`.
    pub on_stderr_line: Option<&'a mut dyn FnMut(&str)>,
    /// Set after the standard environment, so it can replace a default
    /// (an interactive rebase's `GIT_SEQUENCE_EDITOR`).
    pub env: Vec<(&'static str, OsString)>,
}

impl<'a> Request<'a> {
    pub fn new<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self {
            args: args.into_iter().map(|a| a.as_ref().to_owned()).collect(),
            ..Default::default()
        }
    }

    pub fn stdin(mut self, input: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    pub fn cancel(mut self, token: &'a CancelToken) -> Self {
        self.cancel = Some(token);
        self
    }

    pub fn on_stderr_line(mut self, f: &'a mut dyn FnMut(&str)) -> Self {
        self.on_stderr_line = Some(f);
        self
    }

    pub fn env(mut self, key: &'static str, value: impl Into<OsString>) -> Self {
        self.env.push((key, value.into()));
        self
    }
}

/// What a finished command produced.
#[derive(Debug, Clone)]
pub struct Output {
    /// The command as a person would type it (`git -c … status`), for logs.
    pub command_line: String,
    /// The git subcommand (`push`, `commit`, …); empty if there was none.
    pub subcommand: String,
    /// `None` if git was killed by a signal.
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub duration: Duration,
}

impl Output {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }

    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Most runs the command log keeps; older ones drop off.
pub const LOG_CAPACITY: usize = 500;
/// Output kept per log entry (stdout then stderr), in bytes.
const LOG_OUTPUT_BYTES: usize = 16 * 1024;

/// One recorded git run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub started: SystemTime,
    pub command_line: String,
    pub duration: Duration,
    /// `None` if git was killed, cancelled, or never started.
    pub exit_code: Option<i32>,
    pub cancelled: bool,
    /// stdout then stderr, cut to 16 KiB.
    pub output: String,
    /// The thread it ran on (set when recorded), so a job can pick its own
    /// runs out from those of jobs running beside it.
    pub thread: Option<std::thread::ThreadId>,
}

/// Every git run, newest last, bounded to [`LOG_CAPACITY`] entries.
#[derive(Debug, Default)]
pub struct CommandLog {
    entries: Mutex<VecDeque<LogEntry>>,
    /// Entries ever recorded, so a reader can tell the log changed without
    /// copying it (its length stops at the capacity).
    recorded: std::sync::atomic::AtomicU64,
}

impl CommandLog {
    fn push(&self, mut entry: LogEntry) {
        entry.thread = Some(std::thread::current().id());
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() == LOG_CAPACITY {
            entries.pop_front();
        }
        entries.push_back(entry);
        self.recorded
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many entries were ever recorded: changes whenever one is.
    pub fn recorded(&self) -> u64 {
        self.recorded.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Record a command that isn't git (a custom action), so the log shows
    /// it beside git's. Its output is cut and redacted as git's is.
    pub fn record(
        &self,
        command_line: String,
        started: SystemTime,
        duration: Duration,
        exit_code: Option<i32>,
        stdout: &[u8],
        stderr: &str,
    ) {
        self.push(LogEntry {
            started,
            command_line: ferris_core::redact(&command_line).into_owned(),
            duration,
            exit_code,
            cancelled: false,
            output: log_output(stdout, stderr),
            thread: None,
        });
    }

    /// A copy of the log, oldest first.
    pub fn entries(&self) -> Vec<LogEntry> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.iter().cloned().collect()
    }
}

/// stdout then stderr, cut at a character boundary to the log limit.
fn log_output(stdout: &[u8], stderr: &str) -> String {
    let mut text = String::from_utf8_lossy(stdout).into_owned();
    if !text.is_empty() && !stderr.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(stderr);
    // git echoes remote URLs in its errors; the log is shown and copied.
    let mut text = ferris_core::redact(&text).into_owned();
    if text.len() > LOG_OUTPUT_BYTES {
        let mut cut = LOG_OUTPUT_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n… (cut)");
    }
    text
}

/// Runs git in one working directory and records every run.
#[derive(Debug, Clone)]
pub struct GitCommand {
    env: GitEnv,
    cwd: PathBuf,
    log: Arc<CommandLog>,
}

impl GitCommand {
    pub fn new(env: GitEnv, cwd: impl Into<PathBuf>) -> Self {
        Self {
            env,
            cwd: cwd.into(),
            log: Arc::default(),
        }
    }

    pub fn log(&self) -> &CommandLog {
        &self.log
    }

    /// Run with plain arguments: no stdin, no cancel, no progress.
    #[allow(dead_code)] // For CLI read fallbacks; tests use it today.
    pub fn run<I, S>(&self, args: I) -> Result<Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.run_with(Request::new(args))
    }

    pub fn run_with(&self, req: Request<'_>) -> Result<Output> {
        let Request {
            args,
            stdin,
            cancel,
            mut on_stderr_line,
            env,
        } = req;
        let command_line = command_line(&args);
        let subcommand = subcommand(&args);
        let started = SystemTime::now();
        let start = Instant::now();
        let record = |exit_code, cancelled, output: String| {
            self.log.push(LogEntry {
                started,
                command_line: command_line.clone(),
                duration: start.elapsed(),
                exit_code,
                cancelled,
                output,
                thread: None,
            });
        };
        let spawn_failed = |e: std::io::Error| {
            let message = format!("could not start git: {e}");
            record(None, false, message.clone());
            GitError::Other {
                command: command_line.clone(),
                stderr: message,
            }
        };

        let mut cmd = Command::new(&self.env.git);
        cmd.args(STANDARD_FLAGS)
            .args(&args)
            .current_dir(&self.cwd)
            .env("PATH", &self.env.path)
            .env("GIT_TERMINAL_PROMPT", "0")
            // Nothing the app runs may open an editor: git keeps the message
            // it prepared (a merge's, a revert's) instead.
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_MERGE_AUTOEDIT", "no")
            .env("LC_ALL", "C")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for var in CLEARED_ENV {
            cmd.env_remove(var);
        }
        cmd.envs(env);
        if let Some(askpass) = &self.env.askpass {
            cmd.envs(askpass.vars());
        }
        #[cfg(unix)]
        {
            // Its own process group, so cancel can stop ssh and other helpers too.
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = cmd.spawn().map_err(spawn_failed)?;

        // stdin, stdout and stderr each get a thread, so a full pipe never blocks git.
        if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
            std::thread::spawn(move || {
                // git may exit before reading everything; that is its call.
                let _ = pipe.write_all(&input);
            });
        }
        // Shared, not returned by the threads: after git exits they may never
        // end (see PIPE_GRACE), and what they read so far is still needed.
        let out_buf = Arc::new(Mutex::new(Vec::new()));
        let err_buf = Arc::new(Mutex::new(Vec::new()));
        let stdout = child.stdout.take().map(|mut pipe| {
            let buf = out_buf.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    lock(&buf).extend_from_slice(&chunk[..n]);
                }
            })
        });
        let (line_tx, line_rx) = mpsc::channel::<String>();
        let stderr = child.stderr.take().map(|pipe| {
            let buf = err_buf.clone();
            std::thread::spawn(move || {
                split_lines(pipe, |line| {
                    let mut all = lock(&buf);
                    all.extend_from_slice(line);
                    all.push(b'\n');
                    let _ = line_tx.send(String::from_utf8_lossy(line).into_owned());
                });
            })
        });

        let mut deliver = |line: String| {
            if let Some(f) = on_stderr_line.as_mut() {
                f(&line);
            }
        };
        let status = loop {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                kill(&mut child);
                record(None, true, String::new());
                // Pipe threads finish once the group is gone; don't wait on them.
                return Err(GitError::Cancelled);
            }
            match line_rx.recv_timeout(POLL) {
                Ok(line) => deliver(line),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(POLL),
            }
            // Every pass, not only when stderr is quiet or closed: a hook's
            // background child can keep it open, and busy, long after git
            // is done.
            if let Some(status) = child.try_wait().map_err(spawn_failed)? {
                break status;
            }
        };
        // Let the pipes drain, but not for as long as a background child
        // keeps them open.
        let deadline = Instant::now() + PIPE_GRACE;
        let finished =
            |t: &Option<std::thread::JoinHandle<()>>| t.as_ref().is_none_or(|t| t.is_finished());
        while !(finished(&stdout) && finished(&stderr)) && Instant::now() < deadline {
            match line_rx.recv_timeout(POLL) {
                Ok(line) => deliver(line),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                // stderr is done; stdout may still be held open.
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(POLL),
            }
        }
        // Lines that arrived after the last poll.
        for line in line_rx.try_iter() {
            deliver(line);
        }
        let stdout = std::mem::take(&mut *lock(&out_buf));
        let stderr = String::from_utf8_lossy(&std::mem::take(&mut *lock(&err_buf))).into_owned();
        record(status.code(), false, log_output(&stdout, &stderr));
        Ok(Output {
            command_line,
            subcommand,
            exit_code: status.code(),
            stdout,
            stderr,
            duration: start.elapsed(),
        })
    }
}

/// The first argument that is not a global option (skipping `-c`/`-C` values).
fn subcommand(args: &[OsString]) -> String {
    let mut it = args.iter().map(|a| a.to_string_lossy());
    while let Some(arg) = it.next() {
        match arg.as_ref() {
            "-c" | "-C" => {
                it.next();
            }
            a if a.starts_with('-') => {}
            a => return a.to_owned(),
        }
    }
    String::new()
}

/// `git -c … <args>`, quoting arguments that contain spaces.
pub(crate) fn command_line(args: &[OsString]) -> String {
    std::iter::once("git".to_owned())
        .chain(STANDARD_FLAGS.iter().map(|s| (*s).to_owned()))
        .chain(args.iter().map(|a| {
            // A URL can carry a token (`https://x:ghp_…@github.com`), and this
            // line goes in the command log and error details.
            let a = ferris_core::redact(&a.to_string_lossy()).into_owned();
            if a.is_empty() || a.contains(char::is_whitespace) {
                format!("'{a}'")
            } else {
                a
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A poisoned lock still holds the bytes read so far; keep them.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Call `f` for each line ending in `\n` or `\r` (a final unterminated line too).
/// Empty lines between `\r\n` are skipped.
fn split_lines(mut r: impl Read, mut f: impl FnMut(&[u8])) {
    let mut buf = [0u8; 8192];
    let mut line = Vec::new();
    let mut last_was_cr = false;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            match b {
                b'\n' if last_was_cr && line.is_empty() => {}
                b'\n' | b'\r' => {
                    f(&line);
                    line.clear();
                }
                _ => line.push(b),
            }
            last_was_cr = b == b'\r';
        }
    }
    if !line.is_empty() {
        f(&line);
    }
}

/// How long git gets to clean up after SIGTERM before it is killed.
const TERM_GRACE: Duration = Duration::from_secs(2);

/// Stop git and its process group. SIGTERM first: git removes its
/// `index.lock` and ref locks on it, while SIGKILL leaves them behind and
/// every later write fails with "File exists".
fn kill(child: &mut Child) {
    #[cfg(unix)]
    {
        // No libc here (unsafe is forbidden); kill(1) signals the whole group.
        let group = format!("-{}", child.id());
        let signal = |sig: &str| {
            let _ = Command::new("/bin/kill")
                .args([sig, "--", &group])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        signal("-TERM");
        let deadline = std::time::Instant::now() + TERM_GRACE;
        while std::time::Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        signal("-KILL");
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use ferris_core::GitError;

    use super::{CancelToken, GitCommand, Request, split_lines};

    #[test]
    fn other_commands_are_recorded_redacted() {
        let log = super::CommandLog::default();
        log.record(
            "Deploy: curl https://me:secret@ci.example.com".into(),
            std::time::SystemTime::now(),
            std::time::Duration::from_millis(5),
            Some(1),
            b"out",
            "push to https://me:secret@ci.example.com failed",
        );
        let entries = log.entries();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert!(!e.command_line.contains("secret"), "{}", e.command_line);
        assert!(!e.output.contains("secret"), "{}", e.output);
        assert!(e.output.starts_with("out\n"));
        assert_eq!(e.exit_code, Some(1));
    }
    use crate::GitEnv;

    #[test]
    fn command_lines_hide_url_credentials() {
        let args: Vec<std::ffi::OsString> = ["clone", "--", "https://x:ghp_s3cret@github.com/a/b"]
            .iter()
            .map(Into::into)
            .collect();
        let line = super::command_line(&args);
        assert!(!line.contains("ghp_s3cret"), "{line}");
        assert!(line.ends_with("https://***@github.com/a/b"), "{line}");
    }

    fn git(fixture: &ferris_testutil::Fixture) -> GitCommand {
        GitCommand::new(GitEnv::detect().unwrap(), fixture.path())
    }

    #[test]
    fn success_returns_stdout_and_timing() {
        let fx = ferris_testutil::fixture("linear");
        let out = git(&fx).run(["rev-parse", "HEAD"]).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout_str().trim(), fx.git(&["rev-parse", "HEAD"]));
        assert!(out.duration > Duration::ZERO);
        assert_eq!(
            out.command_line,
            "git -c color.ui=false -c core.quotePath=false rev-parse HEAD"
        );
        assert_eq!(out.subcommand, "rev-parse");
    }

    #[test]
    fn non_zero_exit_is_an_output_not_an_error() {
        let fx = ferris_testutil::fixture("linear");
        let out = git(&fx)
            .run(["rev-parse", "--verify", "no-such-ref"])
            .unwrap();
        assert_eq!(out.exit_code, Some(128));
        assert!(!out.success());
        assert!(out.stderr.contains("fatal"), "{}", out.stderr);
    }

    #[test]
    fn stdin_is_fed_to_git() {
        let fx = ferris_testutil::fixture("linear");
        let out = git(&fx)
            .run_with(Request::new(["hash-object", "--stdin"]).stdin("hello\n"))
            .unwrap();
        // `printf 'hello\n' | git hash-object --stdin`
        assert_eq!(
            out.stdout_str().trim(),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[test]
    fn prompts_are_off_and_the_locale_is_c() {
        let fx = ferris_testutil::fixture("linear");
        let out = git(&fx)
            .run([
                "-c",
                "alias.env=!echo \"$GIT_TERMINAL_PROMPT $LC_ALL\"",
                "env",
            ])
            .unwrap();
        assert_eq!(out.stdout_str().trim(), "0 C");
    }

    #[test]
    fn cancel_stops_a_running_command_and_its_children() {
        let fx = ferris_testutil::fixture("linear");
        let token = CancelToken::new();
        let canceller = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            canceller.cancel();
        });
        let marker = fx.path().join("survived");
        let script = format!("alias.slow=!sleep 3; touch '{}'", marker.display());
        let start = Instant::now();
        let result = git(&fx).run_with(Request::new(["-c", &script, "slow"]).cancel(&token));
        assert!(matches!(result, Err(GitError::Cancelled)), "{result:?}");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "returned promptly"
        );
        std::thread::sleep(Duration::from_millis(3_500));
        assert!(!marker.exists(), "the shell git started was killed too");
    }

    /// A hook that leaves something running (`server &`) passes it git's
    /// pipes; the run must end with git, keeping what git printed.
    #[test]
    fn a_background_child_holding_the_pipes_does_not_hold_up_the_run() {
        let fx = ferris_testutil::fixture("linear");
        let start = Instant::now();
        let out = git(&fx)
            .run_with(Request::new([
                "-c",
                "alias.bg=!echo out; echo err >&2; sleep 5 &",
                "bg",
            ]))
            .unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "took {:?}",
            start.elapsed()
        );
        assert!(out.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "out\n");
        assert_eq!(out.stderr, "err\n");
    }

    /// One that keeps writing to the inherited stderr must not hide git's
    /// exit either.
    #[test]
    fn a_chatty_background_child_does_not_hold_up_the_run() {
        let fx = ferris_testutil::fixture("linear");
        let start = Instant::now();
        let out = git(&fx)
            .run_with(Request::new([
                "-c",
                "alias.bg=!yes x | head -n 30000000 >&2 &",
                "bg",
            ]))
            .unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "took {:?}",
            start.elapsed()
        );
        assert!(out.success());
    }

    #[test]
    fn stderr_lines_stream_to_the_caller() {
        let fx = ferris_testutil::fixture("linear");
        let mut lines = Vec::new();
        let mut collect = |l: &str| lines.push(l.to_owned());
        let out = git(&fx)
            .run_with(
                Request::new([
                    "-c",
                    "alias.progress=!printf '10%%\\r50%%\\r100%%, done.\\nok\\n' >&2",
                    "progress",
                ])
                .on_stderr_line(&mut collect),
            )
            .unwrap();
        assert!(out.success(), "{}", out.stderr);
        assert_eq!(lines, ["10%", "50%", "100%, done.", "ok"]);
        assert_eq!(out.stderr, "10%\n50%\n100%, done.\nok\n");
    }

    #[test]
    fn subcommand_skips_global_options() {
        let args = |a: &[&str]| {
            a.iter()
                .map(Into::into)
                .collect::<Vec<std::ffi::OsString>>()
        };
        assert_eq!(
            super::subcommand(&args(&["-c", "a=b", "--no-pager", "push", "-f"])),
            "push"
        );
        assert_eq!(super::subcommand(&args(&["-C", "/x", "status"])), "status");
        assert_eq!(super::subcommand(&args(&["--version"])), "");
    }

    #[test]
    fn every_run_is_logged_and_the_log_is_bounded() {
        let fx = ferris_testutil::fixture("linear");
        let git = git(&fx);
        git.run(["rev-parse", "HEAD"]).unwrap();
        git.run(["rev-parse", "--verify", "no-such-ref"]).unwrap();
        let token = CancelToken::new();
        token.cancel();
        let _ = git.run_with(Request::new(["status"]).cancel(&token));
        let log = git.log().entries();
        assert_eq!(log.len(), 3);
        assert!(log[0].command_line.ends_with("rev-parse HEAD"));
        assert_eq!(log[0].exit_code, Some(0));
        assert_eq!(log[0].output.trim(), fx.git(&["rev-parse", "HEAD"]));
        assert_eq!(log[1].exit_code, Some(128));
        assert!(log[1].output.contains("fatal"));
        assert!(log[2].cancelled);
        assert_eq!(log[2].exit_code, None);
        // Clones share the log, so a repository's runs all land in one place.
        let clone = git.clone();
        for _ in 0..super::LOG_CAPACITY {
            clone.run(["--version"]).unwrap();
        }
        let log = git.log().entries();
        assert_eq!(log.len(), super::LOG_CAPACITY);
        assert!(log.iter().all(|e| e.command_line.ends_with("--version")));
        // Full, the length stays put; the count still moves on each run.
        assert_eq!(git.log().recorded(), 3 + super::LOG_CAPACITY as u64);
        clone.run(["--version"]).unwrap();
        assert_eq!(git.log().recorded(), 4 + super::LOG_CAPACITY as u64);
    }

    #[test]
    fn log_output_is_cut_at_a_char_boundary() {
        let long = "é".repeat(20_000);
        let text = super::log_output(long.as_bytes(), "err");
        assert!(text.len() <= 16 * 1024 + "\n… (cut)".len());
        assert!(text.ends_with("… (cut)"));
        assert_eq!(super::log_output(b"out", "err"), "out\nerr");
        let text = super::log_output(
            b"",
            "fatal: unable to access 'https://me:s3cret@example.com/r.git/'",
        );
        assert!(!text.contains("s3cret"), "{text}");
    }

    #[test]
    fn lines_split_on_cr_and_lf() {
        let mut lines = Vec::new();
        split_lines(&b"a\r\nb\rc\n\nd"[..], |l| {
            lines.push(String::from_utf8_lossy(l).into_owned())
        });
        assert_eq!(lines, ["a", "b", "c", "", "d"]);
    }
}
