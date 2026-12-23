//! Language servers for the script editors, when one is installed: Butter
//! never downloads one.
//!
//! For Python it looks beside the interpreter the collection's scripts run
//! with first, so the packages installed there complete, then on the
//! `PATH`: basedpyright, pyright, python-lsp-server or jedi-language-server.
//! For JavaScript it looks in `node_modules/.bin` from the collection's
//! folder up, then on the `PATH`: typescript-language-server or vtsls.
//!
//! One server runs per language and collection (and Python), started the
//! first time completion needs it and stopped with Butter. Each script is
//! a document at its sidecar file's path, so a Python script's imports of
//! the collection's modules resolve; its text is sent as edited, saved or
//! not. Diagnostics are switched off where the server allows, and ignored.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use butter_core::python;
use butter_core::script::help::Language;
use serde_json::{Value, json};

/// Whether language servers are used: the user can switch them off.
/// Off in tests, which don't start the servers of the machine they run on.
static ENABLED: AtomicBool = AtomicBool::new(!cfg!(test));

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if !on {
        stop_all();
    }
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// How long a server has to start.
const START_TIME: Duration = Duration::from_secs(20);
/// A failed start is tried again after this long.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The language servers Butter knows how to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    BasedPyright,
    Pyright,
    Pylsp,
    Jedi,
    TypeScript,
    Vtsls,
}

impl Kind {
    fn program(self) -> &'static str {
        match self {
            Kind::BasedPyright => "basedpyright-langserver",
            Kind::Pyright => "pyright-langserver",
            Kind::Pylsp => "pylsp",
            Kind::Jedi => "jedi-language-server",
            Kind::TypeScript => "typescript-language-server",
            Kind::Vtsls => "vtsls",
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Kind::BasedPyright | Kind::Pyright | Kind::TypeScript | Kind::Vtsls => &["--stdio"],
            Kind::Pylsp | Kind::Jedi => &[],
        }
    }

    /// Its name, as people know it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::BasedPyright => "basedpyright",
            Kind::Pyright => "Pyright",
            Kind::Pylsp => "python-lsp-server",
            Kind::Jedi => "jedi-language-server",
            Kind::TypeScript => "typescript-language-server",
            Kind::Vtsls => "vtsls",
        }
    }

    fn of(language: Language) -> &'static [Kind] {
        match language {
            Language::Python => &[Kind::BasedPyright, Kind::Pyright, Kind::Pylsp, Kind::Jedi],
            Language::JavaScript => &[Kind::TypeScript, Kind::Vtsls],
        }
    }
}

/// A language server found on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub kind: Kind,
    pub program: PathBuf,
}

/// The server for `language`: for Python, beside `python` first.
pub fn find(language: Language, root: &Path, python: Option<&Path>) -> Option<Found> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    match language {
        Language::Python => {
            if let Some(dir) = python.and_then(Path::parent) {
                dirs.push(dir.to_path_buf());
            }
        }
        Language::JavaScript => {
            dirs.extend(
                root.ancestors()
                    .map(|d| d.join("node_modules").join(".bin")),
            );
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    // A server installed beside the interpreter, or in the project, wins
    // over a better one on the PATH.
    dirs.iter().find_map(|dir| {
        Kind::of(language).iter().find_map(|&kind| {
            program_in(dir, kind.program()).map(|program| Found { kind, program })
        })
    })
}

fn program_in(dir: &Path, name: &str) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    names
        .iter()
        .map(|ext| dir.join(format!("{name}{ext}")))
        .find(|path| path.is_file())
}

/// What a server is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub language: Language,
    pub root: PathBuf,
    /// The setup Python scripts run with.
    pub python: Option<python::Setup>,
}

impl Key {
    /// The interpreter the scripts run with, without making Butter's
    /// environment: a server is no reason to make it.
    pub fn interpreter(&self) -> Option<PathBuf> {
        let setup = self.python.as_ref()?;
        if setup.choice == python::Choice::Butter && !python::venv_python(&setup.venv).is_file() {
            return None;
        }
        python::interpreter(setup, &self.root, &|| false).ok()
    }
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    Starting,
    Running(Arc<Server>),
    Failed(Instant),
}

static SERVERS: Mutex<Vec<(Key, Slot)>> = Mutex::new(Vec::new());

fn servers() -> MutexGuard<'static, Vec<(Key, Slot)>> {
    SERVERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The running server for `key`, when it has started. Otherwise starts it
/// on a thread of its own, unless that failed a short while ago, and
/// returns `None`.
pub fn get(key: &Key) -> Option<Arc<Server>> {
    if !enabled() {
        return None;
    }
    let mut all = servers();
    let at = if let Some(at) = all.iter().position(|(k, _)| k == key) {
        at
    } else {
        all.push((key.clone(), Slot::Empty));
        all.len() - 1
    };
    let slot = &mut all[at].1;
    match slot {
        Slot::Running(server) if server.is_alive() => return Some(Arc::clone(server)),
        Slot::Starting => return None,
        Slot::Failed(at) if at.elapsed() < RETRY_AFTER => return None,
        _ => {}
    }
    *slot = Slot::Starting;
    let key = key.clone();
    let spawned = std::thread::Builder::new()
        .name("language-server".into())
        .spawn(move || {
            let started = Server::start(&key);
            if let Err(err) = &started {
                log::info!(
                    "No {:?} language server for {}: {err}",
                    key.language,
                    key.root.display()
                );
            }
            let mut all = servers();
            if let Some((_, slot)) = all.iter_mut().find(|(k, _)| *k == key) {
                *slot = match started {
                    Ok(server) => Slot::Running(Arc::new(server)),
                    Err(_) => Slot::Failed(Instant::now()),
                };
            }
        });
    if spawned.is_err() {
        all[at].1 = Slot::Failed(Instant::now());
    }
    None
}

/// Stops every server, as when the Python scripts run with changes.
pub fn stop_all() {
    let all = std::mem::take(&mut *servers());
    for (_, slot) in all {
        if let Slot::Running(server) = slot {
            server.stop();
        }
    }
}

/// How positions count characters in a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

/// The line and character of byte `offset` in `text`.
pub fn position(text: &str, offset: usize, encoding: Encoding) -> (u32, u32) {
    let offset = offset.min(text.len());
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..line_start].matches('\n').count();
    let column = &text[line_start..offset];
    let character = match encoding {
        Encoding::Utf8 => column.len(),
        Encoding::Utf16 => column.encode_utf16().count(),
        Encoding::Utf32 => column.chars().count(),
    };
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(character).unwrap_or(u32::MAX),
    )
}

/// The byte offset of `line` and `character` in `text`, kept within the
/// line.
pub fn offset(text: &str, line: u32, character: u32, encoding: Encoding) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let mut left = character as usize;
    for (i, c) in text[start..end].char_indices() {
        let width = match encoding {
            Encoding::Utf8 => c.len_utf8(),
            Encoding::Utf16 => c.len_utf16(),
            Encoding::Utf32 => 1,
        };
        if left < width {
            return start + i;
        }
        left -= width;
    }
    end
}

/// The `file:` URI of a path.
pub fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        out.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

type Reply = Result<Value, String>;

/// A running language server.
pub struct Server {
    pub found: Found,
    encoding: Encoding,
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    next_id: AtomicI64,
    pending: Arc<Mutex<HashMap<i64, mpsc::Sender<Reply>>>>,
    alive: Arc<AtomicBool>,
    /// The documents open in it: their version and text.
    documents: Mutex<HashMap<String, (i32, String)>>,
}

impl Server {
    fn start(key: &Key) -> Result<Server, String> {
        let python = key.interpreter();
        let found = find(key.language, &key.root, python.as_deref())
            .ok_or_else(|| "none is installed".to_owned())?;
        let mut child = Command::new(&found.program)
            .args(found.kind.args())
            .current_dir(&key.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("{} didn't start: {err}", found.program.display()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            return Err("its pipes couldn't be opened".to_owned());
        };
        let stdin = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<i64, mpsc::Sender<Reply>>>> = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let settings = settings(found.kind, python.as_deref());
        {
            let stdin = Arc::clone(&stdin);
            let pending = Arc::clone(&pending);
            let alive = Arc::clone(&alive);
            let settings = settings.clone();
            std::thread::Builder::new()
                .name("language-server-reader".into())
                .spawn(move || read_messages(stdout, &stdin, &pending, &settings, &alive))
                .map_err(|err| err.to_string())?;
        }
        let name = found.kind.name();
        std::thread::Builder::new()
            .name("language-server-log".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    log::debug!("{name}: {line}");
                }
            })
            .map_err(|err| err.to_string())?;
        let mut server = Server {
            found,
            encoding: Encoding::Utf16,
            child: Mutex::new(child),
            stdin,
            next_id: AtomicI64::new(1),
            pending,
            alive,
            documents: Mutex::new(HashMap::new()),
        };
        let root = file_uri(&key.root);
        let folder = key
            .root
            .file_name()
            .map_or_else(|| "collection".into(), |n| n.to_string_lossy().into_owned());
        let reply = server.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": { "name": "Butter", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root,
                "rootPath": key.root,
                "workspaceFolders": [{ "uri": root, "name": folder }],
                "initializationOptions": initialization(server.found.kind, python.as_deref()),
                "capabilities": capabilities(),
            }),
            START_TIME,
        );
        let reply = match reply {
            Ok(reply) => reply,
            Err(err) => {
                server.stop();
                return Err(err);
            }
        };
        server.encoding = match reply["capabilities"]["positionEncoding"].as_str() {
            Some("utf-8") => Encoding::Utf8,
            Some("utf-32") => Encoding::Utf32,
            _ => Encoding::Utf16,
        };
        server.notify("initialized", json!({}));
        server.notify(
            "workspace/didChangeConfiguration",
            json!({ "settings": settings }),
        );
        Ok(server)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    fn send(&self, message: &Value) {
        if !send(&self.stdin, message) {
            self.alive.store(false, Ordering::Relaxed);
        }
    }

    fn notify(&self, method: &str, params: Value) {
        let mut message = json!({ "jsonrpc": "2.0", "method": method });
        message["params"] = params;
        self.send(&message);
    }

    /// Sends a request and waits for its answer, up to `wait`.
    fn request(&self, method: &str, params: Value, wait: Duration) -> Reply {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        lock(&self.pending).insert(id, tx);
        let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        message["params"] = params;
        self.send(&message);
        match rx.recv_timeout(wait) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.pending).remove(&id);
                self.notify("$/cancelRequest", json!({ "id": id }));
                Err(format!("{method} took too long"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the server stopped".to_owned()),
        }
    }

    /// Opens the document at `uri`, or sends its new text.
    fn sync(&self, uri: &str, language: Language, text: &str) {
        let mut documents = lock(&self.documents);
        match documents.get_mut(uri) {
            Some((_, old)) if old == text => {}
            Some((version, old)) => {
                *version += 1;
                old.clear();
                old.push_str(text);
                let version = *version;
                drop(documents);
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": version },
                        "contentChanges": [{ "text": text }],
                    }),
                );
            }
            None => {
                documents.insert(uri.to_owned(), (1, text.to_owned()));
                drop(documents);
                let id = match language {
                    Language::Python => "python",
                    Language::JavaScript => "javascript",
                };
                self.notify(
                    "textDocument/didOpen",
                    json!({
                        "textDocument": { "uri": uri, "languageId": id, "version": 1, "text": text },
                    }),
                );
            }
        }
    }

    /// Closes the document at `uri`.
    pub fn close(&self, uri: &str) {
        if lock(&self.documents).remove(uri).is_some() {
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": uri } }),
            );
        }
    }

    fn at(&self, uri: &str, language: Language, text: &str, offset: usize) -> Value {
        self.sync(uri, language, text);
        let (line, character) = position(text, offset, self.encoding);
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": line, "character": character },
        })
    }

    /// The completions at byte `offset` of the document's `text`.
    pub fn completion(
        &self,
        uri: &str,
        language: Language,
        text: &str,
        offset: usize,
        wait: Duration,
    ) -> Result<lsp_types::CompletionResponse, String> {
        let mut params = self.at(uri, language, text, offset);
        params["context"] = json!({ "triggerKind": 1 });
        let reply = self.request("textDocument/completion", params, wait)?;
        if reply.is_null() {
            return Ok(lsp_types::CompletionResponse::Array(Vec::new()));
        }
        serde_json::from_value(reply).map_err(|err| err.to_string())
    }

    /// What is at byte `offset` of the document's `text`.
    pub fn hover(
        &self,
        uri: &str,
        language: Language,
        text: &str,
        offset: usize,
        wait: Duration,
    ) -> Result<Option<lsp_types::Hover>, String> {
        let params = self.at(uri, language, text, offset);
        let reply = self.request("textDocument/hover", params, wait)?;
        serde_json::from_value(reply).map_err(|err| err.to_string())
    }

    fn stop(&self) {
        if self.is_alive() {
            let _ = self.request("shutdown", Value::Null, Duration::from_millis(500));
            self.notify("exit", Value::Null);
        }
        self.alive.store(false, Ordering::Relaxed);
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let child = self
            .child
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Writes one message. False when the server can't take it.
fn send(stdin: &Mutex<ChildStdin>, message: &Value) -> bool {
    let body = message.to_string();
    let mut stdin = lock(stdin);
    write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).is_ok() && stdin.flush().is_ok()
}

/// Reads the server's messages until it stops: hands answers to whoever
/// waits for them and answers the server's own requests.
fn read_messages(
    stdout: impl std::io::Read,
    stdin: &Mutex<ChildStdin>,
    pending: &Mutex<HashMap<i64, mpsc::Sender<Reply>>>,
    settings: &Value,
    alive: &AtomicBool,
) {
    let mut reader = BufReader::new(stdout);
    while let Some(message) = read_message(&mut reader) {
        let id = message.get("id").cloned();
        if let Some(method) = message.get("method").and_then(Value::as_str) {
            // A request of the server's own needs an answer; anything it
            // tells, diagnostics included, is let go.
            if let Some(id) = id {
                let result = match method {
                    "workspace/configuration" => configuration(settings, &message["params"]),
                    _ => Value::Null,
                };
                send(
                    stdin,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                );
            }
        } else {
            let Some(id) = id.as_ref().and_then(Value::as_i64) else {
                continue;
            };
            let reply = match message.get("error") {
                Some(error) => Err(error["message"].as_str().unwrap_or("failed").to_owned()),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            if let Some(waiting) = lock(pending).remove(&id) {
                let _ = waiting.send(reply);
            }
        }
    }
    alive.store(false, Ordering::Relaxed);
    lock(pending).clear();
}

/// One message: `Content-Length` headers, a blank line, then JSON.
fn read_message(reader: &mut impl std::io::BufRead) -> Option<Value> {
    loop {
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse::<usize>().ok();
            }
        }
        let Some(length) = length else { continue };
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        if let Ok(message) = serde_json::from_slice(&body) {
            return Some(message);
        }
    }
}

/// The answer to `workspace/configuration`: each section asked for, from
/// `settings`.
fn configuration(settings: &Value, params: &Value) -> Value {
    let items = params["items"].as_array().cloned().unwrap_or_default();
    Value::Array(
        items
            .iter()
            .map(|item| match item["section"].as_str() {
                Some(section) => section
                    .split('.')
                    .try_fold(settings, |value, key| value.get(key))
                    .cloned()
                    .unwrap_or(Value::Null),
                None => settings.clone(),
            })
            .collect(),
    )
}

/// The settings a server is given: the Python to read packages from, and
/// no diagnostics, which nothing shows.
fn settings(kind: Kind, python: Option<&Path>) -> Value {
    let python = python.map(|p| p.to_string_lossy().into_owned());
    match kind {
        Kind::BasedPyright | Kind::Pyright => json!({
            "python": {
                "pythonPath": python,
                "analysis": { "typeCheckingMode": "off", "diagnosticMode": "openFilesOnly" },
            },
            "basedpyright": {
                "analysis": { "typeCheckingMode": "off", "diagnosticMode": "openFilesOnly" },
            },
        }),
        Kind::Pylsp => json!({
            "pylsp": {
                "plugins": {
                    "jedi": { "environment": python },
                    "pycodestyle": { "enabled": false },
                    "pyflakes": { "enabled": false },
                    "mccabe": { "enabled": false },
                    "pylint": { "enabled": false },
                },
            },
        }),
        Kind::Jedi | Kind::TypeScript | Kind::Vtsls => json!({}),
    }
}

/// What Butter can do with a server's answers: completion and hover, in
/// UTF-8 or UTF-16 positions, without snippets.
fn capabilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-8", "utf-16"] },
        "textDocument": {
            "synchronization": { "dynamicRegistration": false },
            "completion": {
                "contextSupport": true,
                "completionItem": {
                    "snippetSupport": false,
                    "documentationFormat": ["markdown", "plaintext"],
                    "labelDetailsSupport": true,
                },
            },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
        },
        "workspace": {
            "configuration": true,
            "workspaceFolders": true,
            "didChangeConfiguration": { "dynamicRegistration": false },
        },
    })
}

fn initialization(kind: Kind, python: Option<&Path>) -> Value {
    match kind {
        Kind::Jedi => json!({
            "workspace": { "environmentPath": python },
            "diagnostics": { "enable": false },
        }),
        Kind::TypeScript => {
            json!({ "preferences": { "includeCompletionsForModuleExports": false } })
        }
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_in_the_servers_units() {
        let text = "a\nxé😀z\n";
        let z = text.find('z').unwrap();
        assert_eq!(position(text, z, Encoding::Utf8), (1, 7));
        assert_eq!(position(text, z, Encoding::Utf16), (1, 4));
        assert_eq!(position(text, z, Encoding::Utf32), (1, 3));
        for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
            let (line, character) = position(text, z, encoding);
            assert_eq!(offset(text, line, character, encoding), z);
        }
        // Past the end of a line stays on it; past the last line is the end.
        assert_eq!(offset(text, 0, 9, Encoding::Utf16), 1);
        assert_eq!(offset(text, 9, 0, Encoding::Utf16), text.len());
    }

    #[test]
    fn uris_escape_what_they_must() {
        assert_eq!(
            file_uri(Path::new("/home/a b/c#d.py")),
            "file:///home/a%20b/c%23d.py"
        );
        assert_eq!(file_uri(Path::new("C:\\x\\y.py")), "file:///C:/x/y.py");
    }

    #[test]
    fn messages_are_framed_by_length() {
        let body = r#"{"id":1,"result":"é"}"#;
        let text = format!(
            "Content-Length: {}\r\nContent-Type: x\r\n\r\n{body}",
            body.len()
        );
        let mut reader = std::io::Cursor::new(text.into_bytes());
        assert_eq!(read_message(&mut reader).unwrap()["result"], "é");
        assert_eq!(read_message(&mut reader), None);
    }

    #[test]
    fn configuration_answers_each_section() {
        let settings = settings(Kind::Pyright, Some(Path::new("/v/bin/python")));
        let params = json!({ "items": [{ "section": "python" }, { "section": "python.analysis" }, { "section": "nope" }] });
        let answer = configuration(&settings, &params);
        assert_eq!(answer[0]["pythonPath"], "/v/bin/python");
        assert_eq!(answer[1]["typeCheckingMode"], "off");
        assert_eq!(answer[2], Value::Null);
    }

    /// Completes and explains with each server installed here; skipped
    /// for those that aren't.
    #[test]
    fn installed_servers_complete_and_explain() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(
            root.join("helpers.py"),
            "def double(n):\n    \"Twice n.\"\n    return n * 2\n",
        )
        .unwrap();
        let cases = [
            (
                Language::Python,
                "list.pre.py",
                "import json, helpers\njson.du",
                "dumps",
            ),
            (
                Language::Python,
                "list.post.py",
                "import helpers\nhelpers.dou",
                "double",
            ),
            (
                Language::JavaScript,
                "list.pre.js",
                "const xs = [1];\nxs.fil",
                "filter",
            ),
            (
                Language::JavaScript,
                "list.post.js",
                "JSON.str",
                "stringify",
            ),
        ];
        for (language, file, text, wanted) in cases {
            let key = Key {
                language,
                root: root.clone(),
                python: None,
            };
            if find(language, &root, None).is_none() {
                eprintln!("no {language:?} language server: skipped");
                continue;
            }
            let server = Server::start(&key).unwrap();
            let uri = file_uri(&root.join(file));
            let mut labels = Vec::new();
            // A server may answer before it has read the workspace.
            for _ in 0..20 {
                let reply = server
                    .completion(&uri, language, text, text.len(), Duration::from_secs(10))
                    .unwrap();
                labels = match reply {
                    lsp_types::CompletionResponse::Array(items) => items,
                    lsp_types::CompletionResponse::List(list) => list.items,
                }
                .into_iter()
                .map(|i| i.label)
                .collect::<Vec<_>>();
                if labels.iter().any(|l| l == wanted) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            assert!(labels.iter().any(|l| l == wanted), "{file}: {labels:?}");
            if language == Language::JavaScript {
                // The scripts' sandbox has no browser: its names are left out.
                let reply = server
                    .completion(&uri, language, "Re", 2, Duration::from_secs(10))
                    .unwrap();
                let items = crate::script_help::server_items(
                    language,
                    reply,
                    "Re",
                    0..2,
                    server.encoding(),
                    &[],
                );
                let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
                assert!(!labels.contains(&"ReadableStream"), "{labels:?}");
                assert!(labels.contains(&"Reflect"), "{labels:?}");
            }
            let hover = server
                .hover(
                    &uri,
                    language,
                    text,
                    text.len() - 2,
                    Duration::from_secs(10),
                )
                .unwrap();
            assert!(hover.is_some(), "{file}: no hover");
            server.close(&uri);
            server.stop();
            assert!(!server.is_alive());
        }
    }

    #[test]
    fn servers_beside_the_interpreter_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("venv").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("pylsp"), "").unwrap();
        let found = find(Language::Python, dir.path(), Some(&bin.join("python"))).unwrap();
        assert_eq!(
            (found.kind, found.program),
            (Kind::Pylsp, bin.join("pylsp"))
        );
        let modules = dir.path().join("node_modules").join(".bin");
        std::fs::create_dir_all(&modules).unwrap();
        std::fs::write(modules.join("vtsls"), "").unwrap();
        let found = find(Language::JavaScript, &dir.path().join("orders"), None).unwrap();
        assert_eq!(found.kind, Kind::Vtsls);
    }
}
