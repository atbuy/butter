//! Connecting AI agents to Butter: the entry for `butter mcp` in each
//! agent's own settings file.
//!
//! Only that entry is added or removed. The rest of the file, comments and
//! layout included, stays as it is, and a file that can't be read is left
//! alone.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use toml_edit::{Array, DocumentMut, Item, Table, value};

/// The name Butter has among an agent's servers.
const NAME: &str = "butter";

/// An agent Butter knows how to connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    ClaudeCode,
    OpenCode,
    Codex,
}

/// Whether an agent can start Butter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// There is no sign of the agent on this computer.
    NotInstalled,
    Disconnected,
    Connected,
}

/// Where the agents keep their settings and programs.
#[derive(Debug, Clone)]
pub struct Homes {
    home: PathBuf,
    /// Claude Code's settings file.
    claude: PathBuf,
    /// opencode's settings folder.
    opencode: PathBuf,
    /// Codex's settings folder.
    codex: PathBuf,
    /// The folders programs are looked for in.
    programs: Vec<PathBuf>,
}

impl Homes {
    /// The user's own; `None` without a home folder.
    pub fn of_user() -> Option<Self> {
        let folder = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let mut homes = Self::under(&folder("HOME")?);
        if let Some(dir) = folder("CLAUDE_CONFIG_DIR") {
            homes.claude = dir.join(".claude.json");
        }
        if let Some(dir) = folder("XDG_CONFIG_HOME") {
            homes.opencode = dir.join("opencode");
        }
        if let Some(dir) = folder("CODEX_HOME") {
            homes.codex = dir;
        }
        if let Some(path) = std::env::var_os("PATH") {
            homes.programs.extend(std::env::split_paths(&path));
        }
        Some(homes)
    }

    /// The usual places under the home folder `home`.
    pub fn under(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            claude: home.join(".claude.json"),
            opencode: home.join(".config/opencode"),
            codex: home.join(".codex"),
            // An app started from the desktop may not have these in PATH.
            programs: vec![home.join(".local/bin"), home.join(".opencode/bin")],
        }
    }
}

/// What to call the agent that calls itself `name`, and `title` for people.
pub fn agent_name(name: &str, title: Option<&str>) -> String {
    let known = match name {
        "claude-code" => Some(Program::ClaudeCode),
        "opencode" => Some(Program::OpenCode),
        name if name.starts_with("codex") => Some(Program::Codex),
        _ => None,
    };
    if let Some(program) = known {
        return program.name().to_owned();
    }
    // It can say anything: one short line of it is shown.
    let said: String = title
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(name)
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    match said.trim() {
        "" => "An agent".to_owned(),
        said => said.to_owned(),
    }
}

/// A change to an agent's settings file, to show before it is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub file: PathBuf,
    pub lines: Vec<Line>,
}

/// A line of a [`Change`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// Whether it is new, or already there around the new ones.
    pub added: bool,
}

impl Program {
    pub const ALL: [Program; 3] = [Program::ClaudeCode, Program::OpenCode, Program::Codex];

    pub fn name(self) -> &'static str {
        match self {
            Program::ClaudeCode => "Claude Code",
            Program::OpenCode => "opencode",
            Program::Codex => "Codex",
        }
    }

    /// The command that makes the same change as [`Self::connect`].
    pub fn command(self) -> &'static str {
        match self {
            Program::ClaudeCode => "claude mcp add -s user butter -- butter mcp",
            Program::OpenCode => "butter mcp setup opencode",
            Program::Codex => "codex mcp add butter -- butter mcp",
        }
    }

    fn file(self, homes: &Homes) -> PathBuf {
        match self {
            Program::ClaudeCode => homes.claude.clone(),
            Program::OpenCode => {
                // The one opencode itself changes when both are there.
                let plain = homes.opencode.join("opencode.json");
                let commented = homes.opencode.join("opencode.jsonc");
                if !plain.exists() && commented.exists() {
                    commented
                } else {
                    plain
                }
            }
            Program::Codex => homes.codex.join("config.toml"),
        }
    }

    fn is_installed(self, homes: &Homes) -> bool {
        let (folder, program) = match self {
            Program::ClaudeCode => (homes.home.join(".claude"), "claude"),
            Program::OpenCode => (homes.opencode.clone(), "opencode"),
            Program::Codex => (homes.codex.clone(), "codex"),
        };
        folder.is_dir()
            || self.file(homes).is_file()
            || homes.programs.iter().any(|dir| dir.join(program).is_file())
    }

    /// Whether the agent can start Butter.
    ///
    /// # Errors
    ///
    /// Returns why its settings can't be read.
    pub fn state(self, homes: &Homes) -> Result<State, String> {
        if !self.is_installed(homes) {
            return Ok(State::NotInstalled);
        }
        let file = self.file(homes);
        Ok(match self.settings(&file, &read(&file)?)?.entry() {
            Some(entry) if entry.ours && entry.on => State::Connected,
            _ => State::Disconnected,
        })
    }

    /// What [`Self::connect`] would change.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be changed.
    pub fn preview(self, homes: &Homes) -> Result<Change, String> {
        let file = self.file(homes);
        let before = read(&file)?;
        let after = self.with_butter(&file, &before)?;
        Ok(Change {
            lines: lines(&before, &after),
            file,
        })
    }

    /// Adds Butter to the agent's servers.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be changed; it is as it was then.
    pub fn connect(self, homes: &Homes) -> Result<(), String> {
        let file = self.file(homes);
        // Read again: the agent may have changed it since the preview.
        let after = self.with_butter(&file, &read(&file)?)?;
        write(&file, &after)
    }

    /// Removes Butter from the agent's servers.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be changed; it is as it was then.
    pub fn disconnect(self, homes: &Homes) -> Result<(), String> {
        let file = self.file(homes);
        let settings = self.settings(&file, &read(&file)?)?;
        if !settings.entry().is_some_and(|entry| entry.ours) {
            return Ok(());
        }
        settings.remove();
        write(&file, &settings.into_text())
    }

    fn with_butter(self, file: &Path, text: &str) -> Result<String, String> {
        let settings = self.settings(file, text)?;
        if let Some(entry) = settings.entry() {
            if !entry.ours {
                return Err(format!(
                    "{} already has another server named `{NAME}`",
                    file.display()
                ));
            }
            // One that is turned off.
            settings.remove();
        }
        settings
            .add(self)
            .ok_or_else(|| format!("{} isn't laid out as expected", file.display()))?;
        Ok(settings.into_text())
    }

    fn settings(self, file: &Path, text: &str) -> Result<Settings, String> {
        let invalid = |why: String| format!("{} can't be read: {why}", file.display());
        Ok(match self {
            Program::Codex => {
                let document: DocumentMut = text
                    .parse()
                    .map_err(|err: toml_edit::TomlError| invalid(err.message().to_owned()))?;
                Settings::Toml(std::cell::RefCell::new(document))
            }
            Program::ClaudeCode | Program::OpenCode => {
                let root = CstRootNode::parse(text, &ParseOptions::default())
                    .map_err(|err| invalid(err.to_string()))?;
                if root.value().is_some() && root.object_value().is_none() {
                    return Err(invalid("it isn't a JSON object".to_owned()));
                }
                let path: &[&str] = match self {
                    Program::ClaudeCode => &["mcpServers"],
                    // Version 2 groups the servers there; both versions
                    // read them from `mcp` itself.
                    _ if json_at(&root, &["mcp", "servers"]).is_some() => &["mcp", "servers"],
                    _ => &["mcp"],
                };
                Settings::Json(root, path.to_vec())
            }
        })
    }
}

/// An agent's settings file, as read.
enum Settings {
    /// With the keys that lead to the servers.
    Json(CstRootNode, Vec<&'static str>),
    Toml(std::cell::RefCell<DocumentMut>),
}

/// The server named Butter.
struct Entry {
    /// Whether it starts `butter mcp`.
    ours: bool,
    on: bool,
}

impl Settings {
    fn entry(&self) -> Option<Entry> {
        match self {
            Settings::Json(root, path) => {
                let entry = json_at(root, path)?.get(NAME)?.object_value();
                let entry = entry.as_ref();
                let words = ["command", "args"]
                    .iter()
                    .filter_map(|key| entry?.get(key)?.value())
                    .flat_map(|node| match node.as_array() {
                        Some(array) => array.elements(),
                        None => vec![node],
                    })
                    .filter_map(|node| node.as_string_lit()?.decoded_value().ok())
                    .collect::<Vec<_>>();
                let flag = |key: &str| {
                    entry
                        .and_then(|e| e.get(key)?.value()?.as_boolean_lit())
                        .map(|b| b.value())
                };
                Some(Entry {
                    ours: starts_butter(&words),
                    on: flag("enabled") != Some(false) && flag("disabled") != Some(true),
                })
            }
            Settings::Toml(document) => {
                let document = document.borrow();
                let entry = document.get("mcp_servers")?.get(NAME)?;
                let mut words = Vec::new();
                words.extend(
                    entry
                        .get("command")
                        .and_then(Item::as_str)
                        .map(str::to_owned),
                );
                let args = entry.get("args").and_then(Item::as_array);
                words.extend(
                    args.into_iter()
                        .flatten()
                        .filter_map(|arg| arg.as_str().map(str::to_owned)),
                );
                Some(Entry {
                    ours: starts_butter(&words),
                    on: entry.get("enabled").and_then(Item::as_bool) != Some(false),
                })
            }
        }
    }

    /// Adds the entry; `None` when something else is where the servers
    /// belong.
    fn add(&self, program: Program) -> Option<()> {
        match self {
            Settings::Json(root, path) => {
                let mut servers = root.object_value_or_create()?;
                for key in path {
                    servers = servers.object_value_or_create(key)?;
                }
                let text = |text: &str| CstInputValue::String(text.to_owned());
                let entry = if program == Program::OpenCode {
                    vec![
                        ("type".to_owned(), text("local")),
                        (
                            "command".to_owned(),
                            CstInputValue::Array(vec![text("butter"), text("mcp")]),
                        ),
                    ]
                } else {
                    vec![
                        ("type".to_owned(), text("stdio")),
                        ("command".to_owned(), text("butter")),
                        ("args".to_owned(), CstInputValue::Array(vec![text("mcp")])),
                    ]
                };
                servers.append(NAME, CstInputValue::Object(entry));
            }
            Settings::Toml(document) => {
                let mut document = document.borrow_mut();
                let servers = document
                    .entry("mcp_servers")
                    .or_insert_with(|| {
                        let mut table = Table::new();
                        table.set_implicit(true);
                        Item::Table(table)
                    })
                    .as_table_like_mut()?;
                let mut entry = Table::new();
                entry.insert("command", value("butter"));
                entry.insert("args", value(Array::from_iter(["mcp"])));
                servers.insert(NAME, Item::Table(entry));
            }
        }
        Some(())
    }

    /// Removes the entry, and what held only it.
    fn remove(&self) {
        match self {
            Settings::Json(root, path) => {
                if let Some(entry) = json_at(root, path).and_then(|servers| servers.get(NAME)) {
                    entry.remove();
                }
                for depth in (1..=path.len()).rev() {
                    let Some(holder) = json_at(root, &path[..depth - 1]) else {
                        break;
                    };
                    match holder.get(path[depth - 1]) {
                        Some(key) if key.object_value().is_some_and(|o| is_empty(&o)) => {
                            key.remove();
                        }
                        _ => break,
                    }
                }
            }
            Settings::Toml(document) => {
                let mut document = document.borrow_mut();
                if let Some(servers) = document
                    .get_mut("mcp_servers")
                    .and_then(Item::as_table_like_mut)
                {
                    servers.remove(NAME);
                    if servers.is_empty() {
                        document.remove("mcp_servers");
                    }
                }
            }
        }
    }

    fn into_text(self) -> String {
        let mut text = match self {
            Settings::Json(root, _) => root.to_string(),
            Settings::Toml(document) => document.into_inner().to_string(),
        };
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }
}

fn is_empty(object: &CstObject) -> bool {
    object.properties().is_empty()
        && !object
            .children()
            .iter()
            .any(jsonc_parser::cst::CstNode::is_comment)
}

/// The object `path` leads to.
fn json_at(root: &CstRootNode, path: &[&str]) -> Option<CstObject> {
    path.iter()
        .try_fold(root.object_value()?, |object, key| object.object_value(key))
}

/// Whether the command `words` runs `butter mcp`, from anywhere.
fn starts_butter(words: &[String]) -> bool {
    let program = words
        .first()
        .and_then(|program| Path::new(program).file_stem());
    program.is_some_and(|name| name == "butter") && words.get(1).is_some_and(|word| word == "mcp")
}

/// The new lines of `after`, between the brackets around them. Other lines
/// are left out, as they can hold the keys of other servers.
fn lines(before: &str, after: &str) -> Vec<Line> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let mut start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    // The line before the new ones got a comma.
    if let (Some(was), Some(is)) = (old.get(start), new.get(start))
        && format!("{was},") == *is
    {
        start += 1;
    }
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let added = start..new.len() - end;
    let around = |at: Option<usize>| {
        let text = *new.get(at?)?;
        let bare = text.trim_end().trim_end_matches(',');
        (bare.ends_with('{') || bare.trim() == "}").then(|| Line {
            text: text.to_owned(),
            added: false,
        })
    };
    let first = around(added.start.checked_sub(1));
    let last = around(Some(added.end));
    first
        .into_iter()
        .chain(
            new[added]
                .iter()
                .skip_while(|line| line.trim().is_empty())
                .map(|line| Line {
                    text: (*line).to_owned(),
                    added: true,
                }),
        )
        .chain(last)
        .collect()
}

/// The file's text; a missing one is empty.
fn read(file: &Path) -> Result<String, String> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!("{} can't be read: {err}", file.display())),
    }
}

/// Replaces the file in one step, keeping who can read it. A link to it
/// stays a link.
fn write(file: &Path, text: &str) -> Result<(), String> {
    let write = || -> io::Result<()> {
        let real = match fs::canonicalize(file) {
            Ok(real) => real,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if fs::symlink_metadata(file).is_ok() {
                    return Err(io::Error::other("it links to a file that isn't there"));
                }
                file.to_path_buf()
            }
            Err(err) => return Err(err),
        };
        let dir = real.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let name = real.file_name().unwrap_or_default().to_string_lossy();
        let new = dir.join(format!(".{name}.butter-{}", std::process::id()));
        let result = (|| {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                // These files can hold keys.
                options.mode(0o600);
            }
            let mut out = options.open(&new)?;
            if let Ok(old) = fs::metadata(&real) {
                out.set_permissions(old.permissions())?;
            }
            out.write_all(text.as_bytes())?;
            out.sync_all()?;
            fs::rename(&new, &real)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&new);
        }
        result
    };
    write().map_err(|err| format!("{} can't be changed: {err}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn homes() -> (tempfile::TempDir, Homes) {
        let dir = tempfile::tempdir().unwrap();
        let homes = Homes::under(dir.path());
        (dir, homes)
    }

    fn put(file: &Path, text: &str) {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn added(change: &Change) -> Vec<&str> {
        let new = change.lines.iter().filter(|line| line.added);
        new.map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn an_agent_is_found_connected_and_disconnected() {
        for program in Program::ALL {
            let (_dir, homes) = homes();
            assert_eq!(program.state(&homes), Ok(State::NotInstalled));
            put(&program.file(&homes), "");
            assert_eq!(program.state(&homes), Ok(State::Disconnected));

            let shown = program.preview(&homes).unwrap();
            assert_eq!(fs::read_to_string(&shown.file).unwrap(), "");
            program.connect(&homes).unwrap();
            assert_eq!(program.state(&homes), Ok(State::Connected));
            let text = fs::read_to_string(&shown.file).unwrap();
            for line in added(&shown) {
                assert!(text.contains(line), "{line} in {text}");
            }
            program.disconnect(&homes).unwrap();
            assert_eq!(program.state(&homes), Ok(State::Disconnected));
            assert!(!fs::read_to_string(&shown.file).unwrap().contains("butter"));
        }
    }

    #[test]
    fn an_agent_without_settings_yet_gets_the_file() {
        let (dir, homes) = homes();
        put(&dir.path().join(".opencode/bin/opencode"), "");
        assert_eq!(Program::OpenCode.state(&homes), Ok(State::Disconnected));
        Program::OpenCode.connect(&homes).unwrap();
        let text = fs::read_to_string(dir.path().join(".config/opencode/opencode.json")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"mcp": {"butter": {
                "type": "local", "command": ["butter", "mcp"]
            }}})
        );
    }

    #[test]
    fn the_rest_of_a_json_file_stays_as_it_is() {
        let (_dir, homes) = homes();
        let file = homes.opencode.join("opencode.jsonc");
        let before = "{\n  // My settings\n  \"theme\": \"x\",\n  \"mcp\": {\n    \"other\": {\n      \"type\": \"local\",\n      \"command\": [\"other\"],\n      \"environment\": { \"KEY\": \"s3cret\" }\n    }\n  }\n}\n";
        put(&file, before);
        let shown = Program::OpenCode.preview(&homes).unwrap();
        assert_eq!(shown.file, file);
        assert_eq!(
            added(&shown),
            [
                "    \"butter\": {",
                "      \"type\": \"local\",",
                "      \"command\": [\"butter\", \"mcp\"]",
                "    }",
            ]
        );
        // Other servers' keys aren't shown.
        assert!(!format!("{shown:?}").contains("s3cret"));
        Program::OpenCode.connect(&homes).unwrap();
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.contains("// My settings"));
        assert!(after.contains("\"KEY\": \"s3cret\""));
        Program::OpenCode.disconnect(&homes).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
    }

    #[test]
    fn grouped_servers_are_used_when_there() {
        let (_dir, homes) = homes();
        let file = homes.opencode.join("opencode.json");
        put(&file, r#"{ "mcp": { "servers": {} } }"#);
        Program::OpenCode.connect(&homes).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["mcp"]["servers"]["butter"]["type"], "local");
        assert_eq!(Program::OpenCode.state(&homes), Ok(State::Connected));
    }

    #[test]
    fn the_rest_of_a_toml_file_stays_as_it_is() {
        let (_dir, homes) = homes();
        let file = homes.codex.join("config.toml");
        let before = "# Mine\nmodel = \"x\"\n\n[mcp_servers.other]\ncommand = \"other\"\n\n[projects.\"/a\"]\ntrust_level = \"trusted\"\n";
        put(&file, before);
        let shown = Program::Codex.preview(&homes).unwrap();
        assert_eq!(
            added(&shown)[..3],
            [
                "[mcp_servers.butter]",
                "command = \"butter\"",
                "args = [\"mcp\"]"
            ]
        );
        Program::Codex.connect(&homes).unwrap();
        assert_eq!(Program::Codex.state(&homes), Ok(State::Connected));
        Program::Codex.disconnect(&homes).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
    }

    #[test]
    fn a_server_that_is_off_is_not_connected() {
        let (_dir, homes) = homes();
        let codex = homes.codex.join("config.toml");
        put(
            &codex,
            "[mcp_servers.butter]\ncommand = \"/usr/bin/butter\"\nargs = [\"mcp\"]\nenabled = false\n",
        );
        put(
            &homes.opencode.join("opencode.json"),
            r#"{"mcp": {"butter": {"type": "local", "command": ["butter", "mcp"], "enabled": false}}}"#,
        );
        for program in [Program::Codex, Program::OpenCode] {
            assert_eq!(program.state(&homes), Ok(State::Disconnected));
            program.connect(&homes).unwrap();
            assert_eq!(program.state(&homes), Ok(State::Connected));
        }
    }

    #[test]
    fn what_is_not_understood_is_left_alone() {
        let (_dir, homes) = homes();
        for (program, file, text) in [
            (Program::ClaudeCode, homes.claude.clone(), "{ broken"),
            (Program::ClaudeCode, homes.claude.clone(), "[]"),
            (
                Program::ClaudeCode,
                homes.claude.clone(),
                r#"{"mcpServers": 1}"#,
            ),
            // Another server that happens to have the name.
            (
                Program::ClaudeCode,
                homes.claude.clone(),
                r#"{"mcpServers": {"butter": {"command": "npx", "args": ["butter"]}}}"#,
            ),
            (
                Program::Codex,
                homes.codex.join("config.toml"),
                "model = \n",
            ),
            (
                Program::Codex,
                homes.codex.join("config.toml"),
                "mcp_servers = 1\n",
            ),
        ] {
            put(&file, text);
            assert!(program.preview(&homes).is_err(), "{text}");
            assert!(program.connect(&homes).is_err(), "{text}");
            let _ = program.disconnect(&homes);
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_and_permissions_are_kept() {
        use std::os::unix::fs::PermissionsExt as _;
        let (dir, homes) = homes();
        let real = dir.path().join("dotfiles/claude.json");
        put(&real, "{}");
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &homes.claude).unwrap();
        Program::ClaudeCode.connect(&homes).unwrap();
        assert!(fs::symlink_metadata(&homes.claude).unwrap().is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("butter"));
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }
}
