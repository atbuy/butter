//! Running Python scripts: one worker process per collection and
//! interpreter, kept between runs, that runs scripts sent to it and calls
//! back into Butter for their API, as JSON lines.
//!
//! A run that is stopped, takes too long or loses its worker kills the
//! worker; the next run starts a new one.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value as Json;

use super::{
    ErrorKind, Finished, Input, Limits, Location, PythonHost, Script, ScriptError, ScriptRequest,
    State, input_json, seconds,
};

/// The runtime each worker runs.
const RUNTIME: &str = include_str!("python_runtime.py");

/// What `python -c` runs: checks the version in words Python 2 reads too,
/// then reads the runtime from the standard input, as long as its first line
/// says, and runs it.
const BOOTSTRAP: &str = "import sys\n\
if sys.version_info < (3, 8):\n    \
sys.stderr.write('Butter needs Python 3.8 or newer, and this is Python %d.%d\\n' % sys.version_info[:2])\n    \
sys.exit(3)\n\
n = int(sys.stdin.buffer.readline())\n\
exec(compile(sys.stdin.buffer.read(n), '<butter>', 'exec'), {'__name__': '__butter__'})\n";

/// How long a new worker may take to start, on top of the run's own time.
const START_TIME: Duration = Duration::from_secs(20);
/// Workers kept waiting for a collection's next run.
const IDLE_PER_KEY: usize = 2;
const IDLE_MAX: usize = 8;
/// How much of the worker's error output is kept, to explain a crash.
const STDERR_KEPT: usize = 8 * 1024;

/// Workers waiting for a run.
static IDLE: Mutex<Vec<Worker>> = Mutex::new(Vec::new());

/// Which interpreter, for which collection.
type Key = (PathBuf, PathBuf);

struct Worker {
    key: Key,
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    stderr: Arc<Mutex<VecDeque<u8>>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A message from the worker.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Message {
    Ready(serde::de::IgnoredAny),
    Host { host: String, args: Vec<Json> },
    Done(Finished),
    Error(Thrown),
}

/// A script error as the worker reports it.
#[derive(Deserialize)]
struct Thrown {
    message: String,
    #[serde(default)]
    script: Option<usize>,
    #[serde(default)]
    line: Option<u32>,
}

/// The messages come in different shapes; this reads each by its key.
fn parse(line: &str) -> Option<Message> {
    let value: Json = serde_json::from_str(line).ok()?;
    let object = value.as_object()?;
    if let Some(host) = object.get("host") {
        return Some(Message::Host {
            host: host.as_str()?.to_owned(),
            args: object
                .get("args")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default(),
        });
    }
    serde_json::from_value(value).ok()
}

/// Runs `scripts`, all Python, with the run's state. `request` starts as the
/// request the scripts see and ends with their changes.
pub(super) fn run(
    scripts: &[Script],
    input: &Input<'_>,
    request: &mut ScriptRequest,
    state: &Rc<RefCell<State>>,
    host: PythonHost<'_>,
    limits: Limits,
) -> Result<(), ScriptError> {
    let (deadline, cancel) = {
        let state = state.borrow();
        (state.deadline, Arc::clone(&state.cancel))
    };
    let stopped = || cancel.load(Ordering::Relaxed);
    let thrown = |message: String| ScriptError {
        kind: ErrorKind::Thrown,
        message,
        location: Some(Location {
            file: scripts[0].file.clone(),
            line: 1,
        }),
    };
    let python = crate::python::interpreter(host.setup, host.root, &stopped)
        .map_err(|why| thrown(format!("Python scripts can't run: {why}")))?;
    let key: Key = (python.clone(), host.root.to_path_buf());

    let job = serde_json::json!({
        "run": {
            "input": serde_json::from_str::<Json>(&input_json(input)).unwrap_or_default(),
            "scripts": scripts.iter().map(|s| serde_json::json!({
                "source": s.source,
                "file": s.file.display().to_string(),
                "line": s.line,
            })).collect::<Vec<_>>(),
        }
    })
    .to_string();

    // An idle worker may have died since its last run; then one new one.
    let mut worker = None;
    for fresh in [false, true] {
        let mut candidate = match (fresh, take_idle(&key)) {
            (false, Some(idle)) => idle,
            (false, None) => continue,
            (true, _) => start(&python, host.root, &cancel, deadline + START_TIME)
                .map_err(|e| e.into_error(scripts, limits))?,
        };
        if writeln!(candidate.stdin, "{job}")
            .and_then(|()| candidate.stdin.flush())
            .is_ok()
        {
            worker = Some(candidate);
            break;
        }
    }
    let Some(mut worker) = worker else {
        return Err(thrown("Python couldn't be started".into()));
    };

    loop {
        let line = match next_line(&worker, &cancel, deadline) {
            Ok(line) => line,
            Err(stop) => return Err(stop.into_error_with(&mut worker, scripts, limits)),
        };
        match parse(&line) {
            Some(Message::Host { host, args }) => {
                let answer = match state.borrow_mut().host_call(&host, &args) {
                    Ok(value) => serde_json::json!({ "ok": value }),
                    Err(message) => serde_json::json!({ "error": message }),
                };
                if writeln!(worker.stdin, "{answer}")
                    .and_then(|()| worker.stdin.flush())
                    .is_err()
                {
                    return Err(Stop::Crashed.into_error_with(&mut worker, scripts, limits));
                }
            }
            Some(Message::Done(finished)) => {
                finished.request.apply(request);
                give_back(worker);
                return Ok(());
            }
            Some(Message::Error(thrown)) => {
                give_back(worker);
                let location = match (thrown.script, thrown.line) {
                    (Some(index), Some(line)) => scripts.get(index).map(|s| Location {
                        file: s.file.clone(),
                        line: line + s.line.max(1) - 1,
                    }),
                    _ => None,
                };
                return Err(ScriptError {
                    kind: ErrorKind::Thrown,
                    message: thrown.message,
                    location,
                });
            }
            Some(Message::Ready(_)) | None => {
                let _ = state.borrow_mut().host_call(
                    "log",
                    &[
                        Json::from("warn"),
                        Json::from(format!(
                            "Python sent something Butter didn't expect: {line}"
                        )),
                    ],
                );
            }
        }
    }
}

/// Why waiting on a worker stopped.
enum Stop {
    Cancelled,
    TimedOut,
    /// The worker ended.
    Crashed,
    /// It couldn't be started at all.
    NotStarted(String),
}

impl Stop {
    fn into_error(self, scripts: &[Script], limits: Limits) -> ScriptError {
        let kind = match self {
            Stop::Cancelled => ErrorKind::Cancelled,
            Stop::TimedOut => ErrorKind::TimedOut,
            Stop::Crashed | Stop::NotStarted(_) => ErrorKind::Thrown,
        };
        let message = match self {
            Stop::Cancelled => "the script was stopped".to_owned(),
            Stop::TimedOut => format!(
                "the script took longer than {} and was stopped",
                seconds(limits.time)
            ),
            Stop::Crashed => "Python stopped unexpectedly".to_owned(),
            Stop::NotStarted(why) => why,
        };
        ScriptError {
            kind,
            message,
            location: Some(Location {
                file: scripts[0].file.clone(),
                line: 1,
            }),
        }
    }

    /// The error, with what the worker said before it ended. The worker is
    /// killed: it is in the middle of a run.
    fn into_error_with(
        self,
        worker: &mut Worker,
        scripts: &[Script],
        limits: Limits,
    ) -> ScriptError {
        let crashed = matches!(self, Stop::Crashed);
        let _ = worker.child.kill();
        let status = worker.child.wait().ok();
        let mut error = self.into_error(scripts, limits);
        if crashed {
            error.message = crash_text(status.and_then(|s| s.code()), &tail(worker));
        }
        error
    }
}

/// Why Python ended, from its exit code and last error output.
fn crash_text(code: Option<i32>, stderr: &str) -> String {
    let mut text = match code {
        Some(code) => format!("Python stopped unexpectedly (exit code {code})"),
        None => "Python stopped unexpectedly".to_owned(),
    };
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    if !lines.is_empty() {
        let last = &lines[lines.len().saturating_sub(6)..];
        text.push_str(":\n");
        text.push_str(&last.join("\n"));
    }
    text
}

/// The worker's last error output.
fn tail(worker: &Worker) -> String {
    // Give the reader thread a moment to take what was written last.
    std::thread::sleep(Duration::from_millis(30));
    let kept = worker.stderr.lock().unwrap_or_else(PoisonError::into_inner);
    String::from_utf8_lossy(&kept.iter().copied().collect::<Vec<u8>>()).into_owned()
}

/// Waits for the worker's next line, until the run is stopped or out of
/// time.
fn next_line(
    worker: &Worker,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
    deadline: Instant,
) -> Result<String, Stop> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(Stop::TimedOut);
        }
        match worker
            .lines
            .recv_timeout((deadline - now).min(Duration::from_millis(20)))
        {
            Ok(line) => return Ok(line),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(Stop::Crashed),
        }
    }
}

fn take_idle(key: &Key) -> Option<Worker> {
    let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
    while let Some(at) = idle.iter().position(|w| &w.key == key) {
        let mut worker = idle.remove(at);
        if matches!(worker.child.try_wait(), Ok(None)) {
            return Some(worker);
        }
    }
    None
}

fn give_back(worker: Worker) {
    let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
    if idle.iter().filter(|w| w.key == worker.key).count() >= IDLE_PER_KEY {
        return;
    }
    if idle.len() >= IDLE_MAX {
        idle.remove(0);
    }
    idle.push(worker);
}

/// Ends every waiting worker, as when the interpreter settings change.
pub fn stop_idle_workers() {
    IDLE.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

/// Starts a worker and waits until it is ready.
fn start(
    python: &Path,
    root: &Path,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
    deadline: Instant,
) -> Result<Worker, Stop> {
    let mut command = Command::new(python);
    command
        .args(["-u", "-c", BOOTSTRAP])
        .current_dir(root)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|e| {
        Stop::NotStarted(format!(
            "Python couldn't be started from {}: {e}",
            python.display()
        ))
    })?;
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        let _ = child.kill();
        return Err(Stop::NotStarted("Python couldn't be started".into()));
    };
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let kept = Arc::new(Mutex::new(VecDeque::new()));
    let keep = Arc::clone(&kept);
    std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut buffer = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut buffer) {
            if n == 0 {
                break;
            }
            let mut kept = keep.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend(&buffer[..n]);
            let extra = kept.len().saturating_sub(STDERR_KEPT);
            kept.drain(..extra);
        }
    });
    // When this fails Python ended at once; the wait below says why.
    let _ = write!(stdin, "{}\n{RUNTIME}", RUNTIME.len()).and_then(|()| stdin.flush());
    let mut worker = Worker {
        key: (python.to_path_buf(), root.to_path_buf()),
        child,
        stdin,
        lines,
        stderr: kept,
    };
    match next_line(&worker, cancel, deadline) {
        Ok(line) if matches!(parse(&line), Some(Message::Ready(_))) => Ok(worker),
        Ok(line) => {
            let _ = worker.child.kill();
            Err(Stop::NotStarted(format!(
                "Python at {} didn't start Butter's runtime: it said {line}",
                python.display()
            )))
        }
        Err(Stop::Crashed) => {
            let _ = worker.child.kill();
            let code = worker.child.wait().ok().and_then(|s| s.code());
            let stderr = tail(&worker);
            let text = if code == Some(3) && stderr.contains("Butter needs Python") {
                stderr.trim().to_owned()
            } else if stderr.contains("SyntaxError") && !stderr.contains("<butter>") {
                format!(
                    "{} is too old for Butter's scripts: they need Python 3.8 or newer",
                    python.display()
                )
            } else {
                crash_text(code, &stderr).replacen(
                    "stopped unexpectedly",
                    "couldn't start Butter's runtime",
                    1,
                )
            };
            Err(Stop::NotStarted(text))
        }
        Err(other) => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crashes_are_explained_with_the_last_lines() {
        let text = crash_text(Some(1), "a\n\nTraceback\n  File x\nValueError: no\n");
        assert_eq!(
            text,
            "Python stopped unexpectedly (exit code 1):\na\nTraceback\n  File x\nValueError: no"
        );
        assert_eq!(crash_text(None, ""), "Python stopped unexpectedly");
    }

    #[test]
    fn messages_are_read_by_their_key() {
        assert!(matches!(
            parse(r#"{"host":"log","args":["log","hi"]}"#),
            Some(Message::Host { host, args }) if host == "log" && args.len() == 2
        ));
        assert!(matches!(
            parse(r#"{"ready":"3.12.4"}"#),
            Some(Message::Ready(_))
        ));
        assert!(matches!(
            parse(r#"{"error":{"message":"boom","script":0,"line":3}}"#),
            Some(Message::Error(Thrown {
                script: Some(0),
                line: Some(3),
                ..
            }))
        ));
        assert!(parse("not json").is_none());
    }
}
