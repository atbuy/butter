//! Finding secrets before they are committed.
//!
//! Three things are looked for:
//!
//! - values of the collection's secret variables, as kept on this machine;
//! - common credential shapes: cloud and service keys, private keys, JSON
//!   Web Tokens, bearer and basic credentials, passwords in URLs;
//! - Butter's per-machine files (`.butter/`), such as the encrypted
//!   secrets and `local.json`, which never belong in a repository.
//!
//! [`check_staged`] reads the lines a commit would add, [`check_files`] and
//! [`check_folder`] whole files. Each finding can be passed over from then
//! on (see [`crate::local::LocalSettings::ignore_secret`]), or fixed:
//! [`use_variable`] and [`move_to_secret`] put a variable in the value's
//! place, in the file as staged and in the working tree.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;

use crate::collection::{self, Collection};
use crate::git::{GitError, Repo};
use crate::model::{Environment, Variable};
use crate::secrets::{LOCAL_DIR, SecretStore};

/// Secret values shorter than this aren't looked for: they turn up
/// everywhere by chance.
pub const SHORTEST_VALUE: usize = 6;

/// Files bigger than this aren't read by [`check_files`] and
/// [`check_folder`].
const LARGEST_FILE: u64 = 2 * 1024 * 1024;

/// What kind of credential a value looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    PrivateKey,
    AwsKey,
    GitHubToken,
    GitLabToken,
    SlackToken,
    StripeKey,
    GoogleApiKey,
    GoogleToken,
    ApiKey,
    Jwt,
    Bearer,
    Basic,
    UrlPassword,
}

impl Shape {
    pub fn label(self) -> &'static str {
        match self {
            Shape::PrivateKey => "private key",
            Shape::AwsKey => "AWS access key",
            Shape::GitHubToken => "GitHub token",
            Shape::GitLabToken => "GitLab token",
            Shape::SlackToken => "Slack token",
            Shape::StripeKey => "Stripe secret key",
            Shape::GoogleApiKey => "Google API key",
            Shape::GoogleToken => "Google access token",
            Shape::ApiKey => "secret API key",
            Shape::Jwt => "JSON Web Token",
            Shape::Bearer => "bearer token",
            Shape::Basic => "basic credentials",
            Shape::UrlPassword => "password in a URL",
        }
    }

    /// A short, stable name, for machine-readable output.
    pub fn id(self) -> &'static str {
        match self {
            Shape::PrivateKey => "private-key",
            Shape::AwsKey => "aws-key",
            Shape::GitHubToken => "github-token",
            Shape::GitLabToken => "gitlab-token",
            Shape::SlackToken => "slack-token",
            Shape::StripeKey => "stripe-key",
            Shape::GoogleApiKey => "google-api-key",
            Shape::GoogleToken => "google-token",
            Shape::ApiKey => "api-key",
            Shape::Jwt => "jwt",
            Shape::Bearer => "bearer",
            Shape::Basic => "basic",
            Shape::UrlPassword => "url-password",
        }
    }
}

/// Why something was found.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The value of a secret variable.
    Variable { environment: String, name: String },
    /// Something shaped like a credential.
    Credential(Shape),
    /// One of Butter's per-machine files.
    LocalFile,
}

impl Kind {
    /// What was found, such as "the secret password of Staging".
    pub fn describe(&self) -> String {
        match self {
            Kind::Variable { environment, name } => {
                format!("the value of {name}, secret in {environment}")
            }
            Kind::Credential(shape) => {
                let label = shape.label();
                let article = if label.starts_with(['A', 'a', 'e', 'i', 'o', 'u']) {
                    "an"
                } else {
                    "a"
                };
                format!("{article} {label}")
            }
            Kind::LocalFile => "a file of Butter's kept on this machine only".to_owned(),
        }
    }

    /// A short, stable name, for machine-readable output.
    pub fn id(&self) -> &'static str {
        match self {
            Kind::Variable { .. } => "secret-variable",
            Kind::Credential(shape) => shape.id(),
            Kind::LocalFile => "local-file",
        }
    }
}

/// Something that looks like it shouldn't be committed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Finding {
    /// Relative to the repository's top folder, or to the folder checked,
    /// with `/` between parts.
    pub path: String,
    /// Counted from 1; 0 for a whole file.
    pub line: u32,
    /// In characters, counted from 1; 0 for a whole file.
    pub column: u32,
    pub kind: Kind,
    /// The text found; empty for a whole file.
    pub value: String,
}

impl Finding {
    /// The value with most of it hidden, as shown and printed: enough to
    /// recognise it, too little to use.
    pub fn masked(&self) -> String {
        masked(&self.value)
    }

    /// What ignoring the finding remembers: its value, or for a whole file
    /// its path.
    pub fn key(&self) -> String {
        if self.kind == Kind::LocalFile {
            format!("file:{}", self.path)
        } else {
            format!("value:{}", self.value)
        }
    }

    /// Where it is, as `path:line:column`.
    pub fn place(&self) -> String {
        if self.line == 0 {
            self.path.clone()
        } else {
            format!("{}:{}:{}", self.path, self.line, self.column)
        }
    }
}

/// `value` with most of it hidden.
pub fn masked(value: &str) -> String {
    let count = value.chars().count();
    if count == 0 {
        return String::new();
    }
    let shown = if count >= 16 { 4 } else { 0 };
    let start: String = value.chars().take(shown).collect();
    format!("{start}{}", "•".repeat((count - shown).min(8)))
}

/// A secret variable's value, as kept on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub environment: String,
    pub name: String,
    pub value: String,
}

/// The values of the secret variables of `environments` that `store` has,
/// longest first, and the store's errors, one message per variable it
/// couldn't read.
pub fn known_secrets(
    environments: &[Environment],
    store: &dyn SecretStore,
) -> (Vec<Known>, Vec<String>) {
    let mut known = Vec::new();
    let mut problems = Vec::new();
    for env in environments {
        for var in env.variables.iter().filter(|v| v.secret) {
            match store.get(&env.name, &var.name) {
                Ok(Some(value)) if value.trim().chars().count() >= SHORTEST_VALUE => {
                    known.push(Known {
                        environment: env.name.clone(),
                        name: var.name.clone(),
                        value,
                    });
                }
                Ok(_) => {}
                Err(err) => problems.push(format!("{} of {}: {err}", var.name, env.name)),
            }
        }
    }
    known.sort_by_key(|k| std::cmp::Reverse(k.value.len()));
    (known, problems)
}

/// Whether `path` (relative to anywhere, with `/` between parts) is in a
/// Butter per-machine folder.
pub fn is_local_file(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    parts.contains(&LOCAL_DIR)
}

/// What one line of `path` holds: secret values first, then credential
/// shapes, each part of the line found once.
pub fn check_line(path: &str, number: u32, line: &str, known: &[Known]) -> Vec<Finding> {
    let mut found: Vec<(std::ops::Range<usize>, Kind)> = Vec::new();
    let overlaps = |found: &[(std::ops::Range<usize>, Kind)], r: &std::ops::Range<usize>| {
        found
            .iter()
            .any(|(f, _)| f.start < r.end && r.start < f.end)
    };
    for k in known {
        for (at, _) in line.match_indices(k.value.as_str()) {
            let range = at..at + k.value.len();
            if !overlaps(&found, &range) {
                found.push((
                    range,
                    Kind::Variable {
                        environment: k.environment.clone(),
                        name: k.name.clone(),
                    },
                ));
            }
        }
    }
    for (range, shape) in shapes(line) {
        if !overlaps(&found, &range) {
            found.push((range, Kind::Credential(shape)));
        }
    }
    found.sort_by_key(|(r, _)| r.start);
    found
        .into_iter()
        .map(|(range, kind)| Finding {
            path: path.to_owned(),
            line: number,
            column: u32::try_from(line[..range.start].chars().count() + 1).unwrap_or(u32::MAX),
            kind,
            value: line[range].to_owned(),
        })
        .collect()
}

/// What the text of `path` holds, line by line.
pub fn check_text(path: &str, text: &str, known: &[Known]) -> Vec<Finding> {
    text.lines()
        .zip(1u32..)
        .flat_map(|(line, number)| check_line(path, number, line, known))
        .collect()
}

/// What the staged changes would commit: the lines they add, in every
/// staged file of the repository, and staged per-machine files.
///
/// # Errors
///
/// Returns an error when `git` can't be run or fails.
pub fn check_staged(repo: &Repo, known: &[Known]) -> Result<Vec<Finding>, GitError> {
    let mut findings = Vec::new();
    for staged in repo.staged_additions()? {
        if is_local_file(&staged.path) {
            findings.push(whole_file(&staged.path));
            continue;
        }
        for (number, line) in &staged.added {
            findings.extend(check_line(&staged.path, *number, line, known));
        }
    }
    Ok(findings)
}

/// What the collection's files hold that a commit could take: those Git
/// knows and those it doesn't ignore, read whole. Paths are relative to
/// the repository's top folder.
///
/// # Errors
///
/// Returns an error when `git` can't be run or fails.
pub fn check_files(repo: &Repo, known: &[Known]) -> Result<Vec<Finding>, GitError> {
    let mut findings = Vec::new();
    for path in repo.files()? {
        if is_local_file(&path) {
            findings.push(whole_file(&path));
        } else if let Some(text) = readable(&repo.top.join(&path)) {
            findings.extend(check_text(&path, &text, known));
        }
    }
    Ok(findings)
}

/// What the files in `dir` hold, read whole, for a folder outside Git.
/// Hidden folders, such as `.git` and Butter's own, and `node_modules`
/// aren't read. Paths are relative to `dir`.
///
/// # Errors
///
/// Returns an error when a folder can't be read.
pub fn check_folder(dir: &Path, known: &[Known]) -> io::Result<Vec<Finding>> {
    fn walk(dir: &Path, rel: &str, known: &[Known], out: &mut Vec<Finding>) -> io::Result<()> {
        let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !name.starts_with('.') && name != "node_modules" {
                    walk(&entry.path(), &path, known, out)?;
                }
            } else if kind.is_file() {
                if let Some(text) = readable(&entry.path()) {
                    out.extend(check_text(&path, &text, known));
                }
            }
        }
        Ok(())
    }
    let mut findings = Vec::new();
    walk(dir, "", known, &mut findings)?;
    Ok(findings)
}

fn whole_file(path: &str) -> Finding {
    Finding {
        path: path.to_owned(),
        line: 0,
        column: 0,
        kind: Kind::LocalFile,
        value: String::new(),
    }
}

/// The text of a file that isn't too big, binary or unreadable.
fn readable(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LARGEST_FILE {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

// ----- Credential shapes -----

/// A token that starts with one of `prefixes` and goes on with characters
/// `body` accepts, at least `min` (and at most `max`) of them.
struct Prefixed {
    shape: Shape,
    prefixes: &'static [&'static str],
    body: fn(u8) -> bool,
    min: usize,
    max: usize,
}

fn alnum(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

fn upper_alnum(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit()
}

fn word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn url_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn dashed(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

const PREFIXED: &[Prefixed] = &[
    Prefixed {
        shape: Shape::AwsKey,
        prefixes: &["AKIA", "ASIA", "ABIA", "ACCA"],
        body: upper_alnum,
        min: 16,
        max: 16,
    },
    Prefixed {
        shape: Shape::GitHubToken,
        prefixes: &["ghp_", "gho_", "ghu_", "ghs_", "ghr_"],
        body: alnum,
        min: 36,
        max: usize::MAX,
    },
    Prefixed {
        shape: Shape::GitHubToken,
        prefixes: &["github_pat_"],
        body: word,
        min: 22,
        max: usize::MAX,
    },
    Prefixed {
        shape: Shape::GitLabToken,
        prefixes: &["glpat-"],
        body: url_safe,
        min: 20,
        max: usize::MAX,
    },
    Prefixed {
        shape: Shape::SlackToken,
        prefixes: &["xoxb-", "xoxp-", "xoxa-", "xoxr-", "xoxs-"],
        body: dashed,
        min: 10,
        max: usize::MAX,
    },
    Prefixed {
        shape: Shape::StripeKey,
        prefixes: &["sk_live_", "rk_live_", "sk_test_", "rk_test_"],
        body: alnum,
        min: 16,
        max: usize::MAX,
    },
    Prefixed {
        shape: Shape::GoogleApiKey,
        prefixes: &["AIza"],
        body: url_safe,
        min: 35,
        max: 35,
    },
    Prefixed {
        shape: Shape::GoogleToken,
        prefixes: &["ya29."],
        body: url_safe,
        min: 20,
        max: usize::MAX,
    },
    Prefixed {
        shape: Shape::ApiKey,
        prefixes: &["sk-"],
        body: url_safe,
        min: 32,
        max: usize::MAX,
    },
];

/// Where `line` holds something shaped like a credential, most specific
/// shapes first.
fn shapes(line: &str) -> Vec<(std::ops::Range<usize>, Shape)> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    if let Some(range) = private_key(line) {
        found.push((range, Shape::PrivateKey));
    }
    for pattern in PREFIXED {
        for prefix in pattern.prefixes {
            for (at, _) in line.match_indices(prefix) {
                if at > 0 && word(bytes[at - 1]) {
                    continue;
                }
                let start = at + prefix.len();
                let len = run(bytes, start, pattern.body);
                let ends_clean = bytes.get(start + len).is_none_or(|b| !word(*b));
                if len >= pattern.min && len <= pattern.max && ends_clean {
                    found.push((at..start + len, pattern.shape));
                }
            }
        }
    }
    found.extend(jwts(line).into_iter().map(|r| (r, Shape::Jwt)));
    found.extend(schemes(line));
    found.extend(
        url_passwords(line)
            .into_iter()
            .map(|r| (r, Shape::UrlPassword)),
    );
    found
}

/// How many bytes from `start` on `accept` takes.
fn run(bytes: &[u8], start: usize, accept: fn(u8) -> bool) -> usize {
    bytes
        .get(start..)
        .map_or(0, |rest| rest.iter().take_while(|b| accept(**b)).count())
}

/// A private key's PEM header, with the key's text when it follows on the
/// same line, as in a string with `\n` in it.
fn private_key(line: &str) -> Option<std::ops::Range<usize>> {
    let start = line.find("-----BEGIN ")?;
    let header_end = line[start..].find("PRIVATE KEY-----")? + start + "PRIVATE KEY-----".len();
    let header = &line[start + "-----BEGIN ".len()..header_end - "PRIVATE KEY-----".len()];
    if !header.bytes().all(|b| b.is_ascii_uppercase() || b == b' ') {
        return None;
    }
    let body = run(line.as_bytes(), header_end, |b| {
        b.is_ascii_alphanumeric() || b"+/=\\-".contains(&b) || b == b' '
    });
    Some(start..(header_end + body).min(line.len()))
}

/// JSON Web Tokens: three dot-separated parts, the first two encoded JSON.
fn jwts(line: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    for (at, _) in line.match_indices("eyJ") {
        if at > 0 && url_safe(bytes[at - 1]) {
            continue;
        }
        let first = run(bytes, at, url_safe);
        let second_at = at + first + 1;
        if first < 10 || bytes.get(at + first) != Some(&b'.') {
            continue;
        }
        if !line[second_at..].starts_with("eyJ") {
            continue;
        }
        let second = run(bytes, second_at, url_safe);
        let third_at = second_at + second + 1;
        if second < 10 || bytes.get(second_at + second) != Some(&b'.') {
            continue;
        }
        let third = run(bytes, third_at, url_safe);
        if third >= 10 {
            found.push(at..third_at + third);
        }
    }
    found
}

/// Credentials after `Bearer` and `Basic`, the way an Authorization header
/// carries them. A variable in their place, such as `{{token}}`, isn't
/// one.
fn schemes(line: &str) -> Vec<(std::ops::Range<usize>, Shape)> {
    let bytes = line.as_bytes();
    let lower = line.to_ascii_lowercase();
    let mut found = Vec::new();
    for (scheme, shape) in [("bearer ", Shape::Bearer), ("basic ", Shape::Basic)] {
        for (at, _) in lower.match_indices(scheme) {
            if at > 0 && word(bytes[at - 1]) {
                continue;
            }
            let start = at + scheme.len() + run(bytes, at + scheme.len(), |b| b == b' ');
            let token = |b: u8| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b);
            let len = run(bytes, start, token);
            let value = &line[start..start + len];
            let shaped = match shape {
                Shape::Bearer => len >= 16 && value.bytes().any(|b| b.is_ascii_digit()),
                _ => {
                    len >= 8
                        && base64::engine::general_purpose::STANDARD
                            .decode(value)
                            .ok()
                            .and_then(|d| String::from_utf8(d).ok())
                            .is_some_and(|d| d.contains(':') && !d.ends_with(':'))
                }
            };
            if shaped {
                found.push((start..start + len, shape));
            }
        }
    }
    found
}

/// Passwords in URLs, as in `https://ada:hunter2@example.com`.
fn url_passwords(line: &str) -> Vec<std::ops::Range<usize>> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    for (at, _) in line.match_indices("://") {
        let scheme = bytes[..at]
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_alphanumeric() || b"+.-".contains(b))
            .count();
        if scheme == 0 {
            continue;
        }
        let start = at + 3;
        let authority = run(bytes, start, |b| {
            !b"/?#\"'` \t<>".contains(&b) && !b.is_ascii_control()
        });
        let authority = &line[start..start + authority];
        let Some((userinfo, _)) = authority.rsplit_once('@') else {
            continue;
        };
        let Some((_, password)) = userinfo.split_once(':') else {
            continue;
        };
        if password.is_empty() || password.contains("{{") || password.starts_with('$') {
            continue;
        }
        let from = start + userinfo.len() - password.len();
        found.push(from..from + password.len());
    }
    found
}

// ----- Fixes -----

/// Why a fix couldn't be made.
#[derive(Debug)]
pub enum FixError {
    Git(GitError),
    File {
        path: PathBuf,
        message: String,
    },
    Store(String),
    /// The fix doesn't fit the finding, such as a variable for a whole file.
    Unsuitable(String),
}

impl std::fmt::Display for FixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FixError::Git(err) => err.fmt(f),
            FixError::File { path, message } => write!(f, "{}: {message}", path.display()),
            FixError::Store(message) | FixError::Unsuitable(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for FixError {}

impl From<GitError> for FixError {
    fn from(err: GitError) -> Self {
        FixError::Git(err)
    }
}

/// Puts `{{name}}` in place of the finding's value, everywhere in its file:
/// as staged and in the working tree. Made for a finding that is the value
/// of the secret variable `name`.
///
/// # Errors
///
/// Returns an error when a file can't be read or written, or `git` fails.
pub fn use_variable(repo: &Repo, finding: &Finding, name: &str) -> Result<(), FixError> {
    if finding.value.is_empty() {
        return Err(FixError::Unsuitable(
            "a whole file can't be replaced by a variable".to_owned(),
        ));
    }
    let with = format!("{{{{{name}}}}}");
    rewrite(repo, &finding.path, |text| {
        Ok(text
            .contains(&finding.value)
            .then(|| text.replace(&finding.value, &with)))
    })
}

/// Makes the finding's value a secret variable. In an environment file,
/// the variable holding it becomes secret. Anywhere else, `{{name}}` takes
/// the value's place and `name` becomes a secret of `environment`, whose
/// file must not have a variable of that name. The value goes to `store`
/// first, so nothing is lost if a file can't be written.
///
/// # Errors
///
/// Returns an error when the store or a file can't be written, or `git`
/// fails.
pub fn move_to_secret(
    repo: &Repo,
    collection: &Collection,
    finding: &Finding,
    environment: &str,
    name: &str,
    store: &dyn SecretStore,
) -> Result<(), FixError> {
    if finding.value.is_empty() {
        return Err(FixError::Unsuitable(
            "a whole file can't become a secret".to_owned(),
        ));
    }
    let in_collection = repo.in_collection(&finding.path);
    if let Some(rel) = in_collection
        .as_deref()
        .filter(|p| collection::is_environment_file(p))
    {
        return secret_in_environment(repo, collection, rel, finding, store);
    }
    let Some(file) = environment_file(collection, environment) else {
        return Err(FixError::Unsuitable(format!(
            "there's no environment named {environment}"
        )));
    };
    let current = collection::EnvironmentFile::open(&file).map_err(|err| FixError::File {
        path: file.clone(),
        message: err.to_string(),
    })?;
    if current
        .environment()
        .variables
        .iter()
        .any(|v| v.name == name)
    {
        return Err(FixError::Unsuitable(format!(
            "{environment} has a variable named {name} already"
        )));
    }
    store
        .set(environment, name, &finding.value)
        .map_err(|err| FixError::Store(err.to_string()))?;
    let add = |env: &mut Environment| {
        env.variables.push(Variable {
            name: name.to_owned(),
            value: String::new(),
            enabled: true,
            secret: true,
        });
    };
    let env_path = repo_path_of(repo, &file);
    // The environment file is staged along only when nothing else in it
    // waits to be staged, so no other edit is committed by surprise.
    let clean = repo.index_text(&env_path).ok() == fs::read_to_string(&file).ok();
    rewrite_one(&file, |text| {
        collection::rewrite_environment(&file, text, add)
            .map(Some)
            .map_err(|err| err.to_string())
    })?;
    if clean {
        let text = fs::read_to_string(&file).map_err(|err| FixError::File {
            path: file.clone(),
            message: err.to_string(),
        })?;
        repo.set_index_text(&env_path, &text)?;
    }
    use_variable(repo, finding, name)
}

/// Makes the variable of the environment file at `rel` that holds the
/// finding's value secret, as staged and in the working tree.
fn secret_in_environment(
    repo: &Repo,
    collection: &Collection,
    rel: &Path,
    finding: &Finding,
    store: &dyn SecretStore,
) -> Result<(), FixError> {
    let path = collection.root.join(rel);
    let environment = rel
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let holding = |text: &str| -> Option<Variable> {
        read_environment(&path, text)?
            .variables
            .into_iter()
            .find(|v| !v.secret && v.value.contains(&finding.value))
    };
    let staged = repo.index_text(&finding.path)?;
    let Some(variable) = holding(&staged) else {
        return Err(FixError::Unsuitable(
            "no variable in the environment holds the value".to_owned(),
        ));
    };
    // The value used on this machine is the working tree's, when it has
    // the variable still.
    let working = fs::read_to_string(&path).ok();
    let value = working
        .as_deref()
        .and_then(|text| read_environment(&path, text))
        .and_then(|env| env.variables.into_iter().find(|v| v.name == variable.name))
        .filter(|v| !v.secret && !v.value.is_empty())
        .map_or(variable.value.clone(), |v| v.value);
    store
        .set(&environment, &variable.name, &value)
        .map_err(|err| FixError::Store(err.to_string()))?;
    let make_secret = |text: &str| {
        collection::rewrite_environment(&path, text, |env| {
            for var in &mut env.variables {
                if var.name == variable.name {
                    var.secret = true;
                    var.value.clear();
                }
            }
        })
        .map(Some)
        .map_err(|err| err.to_string())
    };
    rewrite(repo, &finding.path, make_secret)
}

fn read_environment(path: &Path, text: &str) -> Option<Environment> {
    let mut found = None;
    collection::rewrite_environment(path, text, |env| found = Some(env.clone())).ok()?;
    found
}

/// The file of the environment named `name`.
fn environment_file(collection: &Collection, name: &str) -> Option<PathBuf> {
    let dir = collection::environments_dir(&collection.root);
    ["butter", "bru"]
        .iter()
        .map(|ext| dir.join(format!("{name}.{ext}")))
        .find(|p| p.is_file())
}

/// `path` (absolute) relative to the repository's top folder.
fn repo_path_of(repo: &Repo, path: &Path) -> String {
    let rel = path.strip_prefix(&repo.top).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Changes the file at `path` (relative to the top folder) as staged and
/// in the working tree, where `change` gives a new text.
fn rewrite(
    repo: &Repo,
    path: &str,
    change: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<(), FixError> {
    let staged = repo.index_text(path)?;
    let file = repo.top.join(path);
    let new_staged = change(&staged).map_err(|message| FixError::File {
        path: file.clone(),
        message,
    })?;
    if file.is_file() {
        rewrite_one(&file, &change)?;
    }
    if let Some(text) = new_staged {
        repo.set_index_text(path, &text)?;
    }
    Ok(())
}

/// Changes the file at `path` (absolute), where `change` gives a new text.
fn rewrite_one(
    path: &Path,
    change: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<(), FixError> {
    let fail = |message: String| FixError::File {
        path: path.to_path_buf(),
        message,
    };
    let text = fs::read_to_string(path).map_err(|err| fail(err.to_string()))?;
    match change(&text).map_err(fail)? {
        Some(new) if new != text => collection::request_file::write_atomically(path, &new)
            .map_err(|err| fail(err.to_string())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str) -> Vec<(String, Kind)> {
        check_line("a.butter", 1, line, &[])
            .into_iter()
            .map(|f| (f.value, f.kind))
            .collect()
    }

    fn shape(line: &str) -> Vec<(String, Shape)> {
        kinds(line)
            .into_iter()
            .map(|(v, k)| match k {
                Kind::Credential(s) => (v, s),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn credential_shapes_are_found() {
        let aws = "AKIAIOSFODNN7EXAMPLE";
        assert_eq!(
            shape(&format!("key = \"{aws}\"")),
            [(aws.to_owned(), Shape::AwsKey)]
        );
        let gh = format!("ghp_{}", "a1".repeat(18));
        assert_eq!(shape(&format!("token: {gh}")), [(gh, Shape::GitHubToken)]);
        let stripe = format!("sk_live_{}", "a1B2".repeat(6));
        assert_eq!(shape(&stripe), [(stripe.clone(), Shape::StripeKey)]);
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        // Inside a bearer header, the token is found once, by its shape.
        assert_eq!(
            shape(&format!("Authorization: Bearer {jwt}")),
            [(jwt.to_owned(), Shape::Jwt)]
        );
        assert_eq!(
            shape("Authorization: Bearer 8f2b1c9d4e7a6b5c3d2e"),
            [("8f2b1c9d4e7a6b5c3d2e".to_owned(), Shape::Bearer)]
        );
        // "ada:hunter2"
        assert_eq!(
            shape("value = \"Basic YWRhOmh1bnRlcjI=\""),
            [("YWRhOmh1bnRlcjI=".to_owned(), Shape::Basic)]
        );
        assert_eq!(
            shape("url = \"https://ada:hunter2@db.example.com/orders\""),
            [("hunter2".to_owned(), Shape::UrlPassword)]
        );
        let key = "body = \"-----BEGIN RSA PRIVATE KEY-----\\nMIIEow\"";
        assert_eq!(
            shape(key),
            [(
                "-----BEGIN RSA PRIVATE KEY-----\\nMIIEow".to_owned(),
                Shape::PrivateKey
            )]
        );
    }

    #[test]
    fn variables_and_ordinary_text_are_not_credentials() {
        for line in [
            "Authorization: Bearer {{token}}",
            "auth = { type = \"bearer\", token = \"{{accessToken}}\" }",
            "url = \"https://{{user}}:{{password}}@example.com\"",
            "url = \"https://ada@example.com/a:b\"",
            "url = \"https://example.com/?next=http://x:y\"",
            "description = \"Basic authentication, the bearer of good news\"",
            "name = \"task-something-long-enough-to-matter-here\"",
            "AKIA_NOT_A_KEY",
            "-----BEGIN PUBLIC KEY-----",
        ] {
            assert_eq!(kinds(line), [], "{line}");
        }
    }

    #[test]
    fn secret_values_are_found_with_their_variable() {
        let known = [Known {
            environment: "Staging".to_owned(),
            name: "password".to_owned(),
            value: "s3cret-value".to_owned(),
        }];
        let found = check_text(
            "orders/a.butter",
            "x = 1\npass = \"s3cret-value\"\n",
            &known,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].place(), "orders/a.butter:2:9");
        assert_eq!(
            found[0].kind.describe(),
            "the value of password, secret in Staging"
        );
        assert_eq!(found[0].masked(), "••••••••");
        assert_eq!(masked("ghp_abcdefghijklmnopqrstuvwxyz"), "ghp_••••••••");
    }

    #[test]
    fn butters_own_folder_is_local() {
        assert!(is_local_file("shop/.butter/secrets.json"));
        assert!(is_local_file(".butter/local.json"));
        assert!(!is_local_file("shop/butter/local.json"));
        assert!(!is_local_file(".butter"));
    }
}
