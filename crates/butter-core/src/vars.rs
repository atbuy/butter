//! Variables and `{{name}}` placeholders.
//!
//! Variables come in layers. When two layers define the same name, the more
//! specific one wins, from lowest to highest priority:
//!
//! 1. collection variables
//! 2. the selected environment (including secrets)
//! 3. folder variables, outer folders first
//! 4. request variables
//! 5. runtime variables, set while requests run
//!
//! `{{process.env.NAME}}` reads the collection's `.env` file, falling back to
//! the environment Butter was started in.
//!
//! `{{$uuid}}`, `{{$timestamp}}` and the other [dynamic values](crate::dynamic)
//! are made new each time they are filled in, unless a variable has that
//! name. The values made are listed in [`Resolved::generated`].
//!
//! A variable's value may itself contain placeholders; they are resolved too.
//!
//! ```
//! use butter_core::vars::{Layer, Source, Variables};
//!
//! let mut vars = Variables::new();
//! vars.push(Layer::new(Source::Collection).with("host", "example.com"));
//! vars.push(Layer::new(Source::Request).with("url", "https://{{host}}/users"));
//!
//! let resolved = vars.resolve("GET {{url}}?page={{page}}");
//! assert_eq!(resolved.text, "GET https://example.com/users?page={{page}}");
//! assert_eq!(resolved.missing(), ["page"]);
//! ```

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::collection::{Collection, Folder};
use crate::model::{Environment, KeyValue, Request};
use crate::secrets::SecretStore;

/// How deeply placeholders inside variable values are followed before giving up.
const MAX_DEPTH: usize = 32;

/// The prefix that reads from the process environment and `.env`.
const PROCESS_ENV: &str = "process.env.";

/// Where a variable comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Collection,
    Environment(String),
    Folder(PathBuf),
    Request,
    /// The row of a data file a collection run is on.
    Data,
    Runtime,
    /// Values given on the command line or by the caller.
    Override,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Collection => f.write_str("collection"),
            Source::Environment(name) => write!(f, "environment {name}"),
            Source::Folder(path) => write!(f, "folder {}", path.display()),
            Source::Request => f.write_str("request"),
            Source::Data => f.write_str("data file"),
            Source::Runtime => f.write_str("runtime"),
            Source::Override => f.write_str("override"),
        }
    }
}

/// A variable's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    pub value: String,
    /// Secret values are hidden wherever requests are shown.
    pub secret: bool,
    /// For a secret whose value isn't available on this machine: why not.
    pub unavailable: Option<String>,
}

/// One layer of variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub source: Source,
    values: HashMap<String, Value>,
}

impl Layer {
    pub fn new(source: Source) -> Self {
        Self {
            source,
            values: HashMap::new(),
        }
    }

    /// Adds a plain value, replacing an earlier one with the same name.
    #[must_use]
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.set(name, value, false);
        self
    }

    /// Sets a value, replacing an earlier one with the same name.
    pub fn set(&mut self, name: &str, value: &str, secret: bool) {
        self.values.insert(
            name.to_owned(),
            Value {
                value: value.to_owned(),
                secret,
                unavailable: None,
            },
        );
    }

    /// Adds the enabled pairs, later ones replacing earlier ones.
    pub fn extend_enabled<'a>(&mut self, pairs: impl IntoIterator<Item = &'a KeyValue>) {
        for pair in pairs.into_iter().filter(|p| p.enabled) {
            self.set(&pair.name, &pair.value, false);
        }
    }

    /// The value of a variable in this layer.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.get(name)
    }

    /// Removes a variable, returning its value.
    pub fn remove(&mut self, name: &str) -> Option<Value> {
        self.values.remove(name)
    }

    /// Every variable in the layer, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }

    /// The number of variables in the layer.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Something that went wrong while filling in placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Issue {
    /// No layer defines the variable. The placeholder is left as it is.
    Missing(String),
    /// The variable is a secret with no value on this machine.
    SecretUnavailable { name: String, reason: String },
    /// The variable's value refers back to itself, directly or not.
    Cycle(String),
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Issue::Missing(name) => write!(f, "{{{{{name}}}}} is not defined"),
            Issue::SecretUnavailable { name, reason } => {
                write!(f, "secret {{{{{name}}}}} has no value: {reason}")
            }
            Issue::Cycle(name) => write!(f, "{{{{{name}}}}} refers to itself"),
        }
    }
}

/// Text with its placeholders filled in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolved {
    pub text: String,
    /// Problems found, each listed once, in the order they were met.
    pub issues: Vec<Issue>,
    /// The secret values that went into `text`, so they can be hidden.
    pub secrets: Vec<String>,
    /// The dynamic values made, name (with its `$`) and value, in order.
    pub generated: Vec<(String, String)>,
}

impl Resolved {
    /// The names of variables that aren't defined anywhere.
    pub fn missing(&self) -> Vec<&str> {
        self.issues
            .iter()
            .filter_map(|issue| match issue {
                Issue::Missing(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    /// `text` with every secret value replaced by `mask`.
    pub fn masked(&self, mask: &str) -> String {
        mask_secrets(&self.text, &self.secrets, mask)
    }
}

/// Replaces every occurrence of the given secret values with `mask`, longest
/// first, so a secret that contains another is hidden whole.
pub fn mask_secrets(text: &str, secrets: &[String], mask: &str) -> String {
    let mut secrets: Vec<&String> = secrets.iter().filter(|s| !s.is_empty()).collect();
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_owned();
    for secret in secrets {
        out = out.replace(secret.as_str(), mask);
    }
    out
}

/// The variables in scope for a request.
#[derive(Debug, Clone, Default)]
pub struct Variables {
    /// Lowest priority first.
    layers: Vec<Layer>,
    process_env: HashMap<String, String>,
    /// Whether the values of `process_env` are hidden like secrets.
    process_env_is_secret: bool,
    /// Secrets are left as their `{{name}}` placeholders.
    keep_secrets: bool,
}

impl Variables {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a layer that takes priority over the ones before it.
    pub fn push(&mut self, layer: Layer) {
        self.layers.push(layer);
    }

    /// The layers, lowest priority first.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    /// Adds a layer just below the one with source `below`, or on top when
    /// there is none.
    pub fn insert_below(&mut self, below: &Source, layer: Layer) {
        match self.layers.iter().position(|l| &l.source == below) {
            Some(ix) => self.layers.insert(ix, layer),
            None => self.layers.push(layer),
        }
    }

    /// The layer with this source, if there is one, for editing.
    pub fn layer_mut(&mut self, source: &Source) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| &l.source == source)
    }

    /// The same variables, but with every secret left as its `{{name}}`
    /// placeholder, as in a request shown or copied without its secrets.
    #[must_use]
    pub fn keeping_secrets(mut self) -> Self {
        self.keep_secrets = true;
        self
    }

    /// Sets the values `{{process.env.NAME}}` reads.
    pub fn set_process_env(&mut self, values: HashMap<String, String>) {
        self.process_env = values;
    }

    /// Sets the values `{{process.env.NAME}}` reads, and hides them like
    /// secrets.
    pub fn set_secret_process_env(&mut self, values: HashMap<String, String>) {
        self.process_env = values;
        self.process_env_is_secret = true;
    }

    /// The values of the process environment that are hidden like secrets.
    /// Ones too short to be a secret are left out: hiding every `1` would
    /// spoil what is shown.
    pub fn secret_process_env(&self) -> impl Iterator<Item = &str> {
        self.process_env
            .values()
            .filter(|value| self.process_env_is_secret && value.len() >= 4)
            .map(String::as_str)
    }

    /// The value `{{process.env.NAME}}` reads.
    pub fn process_env(&self, name: &str) -> Option<&str> {
        self.process_env.get(name).map(String::as_str)
    }

    /// The value a name resolves to, and the layer it comes from.
    pub fn get(&self, name: &str) -> Option<(&Value, &Source)> {
        self.layers
            .iter()
            .rev()
            .find_map(|layer| layer.get(name).map(|v| (v, &layer.source)))
    }

    /// Fills in every `{{name}}` placeholder in `text`.
    pub fn resolve(&self, text: &str) -> Resolved {
        let mut out = Resolved::default();
        let mut stack = Vec::new();
        out.text = self.expand(text, &mut stack, &mut out);
        out
    }

    fn expand(&self, text: &str, stack: &mut Vec<String>, out: &mut Resolved) -> String {
        let mut result = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(mut start) = rest.find("{{") {
            // In `{{{name}}}` the placeholder starts at the last `{{`.
            while rest[start + 2..].starts_with('{') {
                start += 1;
            }
            let Some(len) = rest[start + 2..].find("}}") else {
                break;
            };
            let inner = &rest[start + 2..start + 2 + len];
            let end = start + 2 + len + 2;
            result.push_str(&rest[..start]);
            let name = inner.trim();
            let placeholder = &rest[start..end];
            match self.lookup(name, stack, out) {
                Some(value) if is_name(name) => result.push_str(&value),
                _ => result.push_str(placeholder),
            }
            rest = &rest[end..];
        }
        result.push_str(rest);
        result
    }

    fn lookup(&self, name: &str, stack: &mut Vec<String>, out: &mut Resolved) -> Option<String> {
        if !is_name(name) {
            return None;
        }
        if let Some(key) = name.strip_prefix(PROCESS_ENV) {
            let Some(value) = self.process_env.get(key).cloned() else {
                note(out, Issue::Missing(name.to_owned()));
                return None;
            };
            if self.process_env_is_secret {
                if self.keep_secrets {
                    return None;
                }
                if !value.is_empty() && !out.secrets.contains(&value) {
                    out.secrets.push(value.clone());
                }
            }
            return Some(value);
        }
        let Some((value, _)) = self.get(name) else {
            if let Some(value) = crate::dynamic::generate(name) {
                out.generated.push((name.to_owned(), value.clone()));
                return Some(value);
            }
            note(out, Issue::Missing(name.to_owned()));
            return None;
        };
        if value.secret && self.keep_secrets {
            return None;
        }
        if let Some(reason) = &value.unavailable {
            note(
                out,
                Issue::SecretUnavailable {
                    name: name.to_owned(),
                    reason: reason.clone(),
                },
            );
            return None;
        }
        if stack.iter().any(|n| n == name) || stack.len() >= MAX_DEPTH {
            note(out, Issue::Cycle(name.to_owned()));
            return None;
        }
        stack.push(name.to_owned());
        let expanded = self.expand(&value.value, stack, out);
        stack.pop();
        if value.secret && !out.secrets.contains(&expanded) {
            out.secrets.push(expanded.clone());
        }
        Some(expanded)
    }

    /// The variables for a request in a collection: collection variables,
    /// then the environment (with secrets from `secrets`), then each folder
    /// from the outside in, then the request's own variables.
    pub fn for_request(
        collection: &Collection,
        folders: &[&Folder],
        request: &Request,
        environment: Option<&Environment>,
        secrets: &dyn SecretStore,
    ) -> Self {
        let mut vars = Self::new();

        let mut layer = Layer::new(Source::Collection);
        layer.extend_enabled(&collection.defaults.vars_pre_request);
        vars.push(layer);

        if let Some(env) = environment {
            vars.push(environment_layer(env, secrets));
        }

        for folder in folders {
            let mut layer = Layer::new(Source::Folder(folder.path.clone()));
            layer.extend_enabled(&folder.defaults.vars_pre_request);
            vars.push(layer);
        }

        let mut layer = Layer::new(Source::Request);
        layer.extend_enabled(&request.vars_pre_request);
        vars.push(layer);
        vars.push(Layer::new(Source::Runtime));

        vars.set_process_env(process_env(&collection.root));
        vars
    }
}

/// An environment's enabled variables, with secret values looked up in `secrets`.
pub fn environment_layer(env: &Environment, secrets: &dyn SecretStore) -> Layer {
    let mut layer = Layer::new(Source::Environment(env.name.clone()));
    for var in env.variables.iter().filter(|v| v.enabled) {
        if !var.secret {
            layer.set(&var.name, &var.value, false);
            continue;
        }
        let value = match secrets.get(&env.name, &var.name) {
            Ok(Some(value)) => Value {
                value,
                secret: true,
                unavailable: None,
            },
            // A secret stored in the file itself is still a secret.
            Ok(None) if !var.value.is_empty() => Value {
                value: var.value.clone(),
                secret: true,
                unavailable: None,
            },
            Ok(None) => Value {
                value: String::new(),
                secret: true,
                unavailable: Some(format!(
                    "not set on this machine (stored in {})",
                    secrets.describe()
                )),
            },
            Err(err) => Value {
                value: String::new(),
                secret: true,
                unavailable: Some(err.to_string()),
            },
        };
        layer.values.insert(var.name.clone(), value);
    }
    layer
}

/// The collection's `.env` file on top of the process environment.
fn process_env(root: &Path) -> HashMap<String, String> {
    let mut values: HashMap<String, String> = std::env::vars().collect();
    values.extend(dotenv(root));
    values
}

/// The pairs in the collection's `.env` file, in file order. Empty when
/// there is no such file or it can't be read.
pub fn dotenv(root: &Path) -> Vec<(String, String)> {
    dotenvy::from_path_iter(root.join(".env")).map_or_default(|iter| iter.flatten().collect())
}

/// A `{{name}}` placeholder found in some text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placeholder {
    /// The bytes of the whole placeholder, braces included.
    pub range: Range<usize>,
    /// The variable's name, without the spaces around it.
    pub name: String,
}

/// The placeholders in `text`, found the way [`Variables::resolve`] finds
/// them: `{{{name}}}` holds the placeholder `{{name}}`, and text between the
/// braces that isn't a name (`{{ a b }}`) is not a placeholder.
pub fn placeholders(text: &str) -> Vec<Placeholder> {
    let mut found = Vec::new();
    let mut base = 0;
    while let Some(mut start) = text[base..].find("{{").map(|i| base + i) {
        while text[start + 2..].starts_with('{') {
            start += 1;
        }
        let Some(len) = text[start + 2..].find("}}") else {
            break;
        };
        let end = start + 2 + len + 2;
        let name = text[start + 2..start + 2 + len].trim();
        if is_name(name) {
            found.push(Placeholder {
                range: start..end,
                name: name.to_owned(),
            });
        }
        base = end;
    }
    found
}

/// A placeholder being typed: `{{na` with the caret after `na`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPlaceholder {
    /// The part of the name before the caret.
    pub typed: Range<usize>,
    /// What a chosen name followed by `}}` replaces: the typed part, the rest
    /// of the name after the caret and the closing braces, if they are there.
    pub replace: Range<usize>,
}

/// The placeholder the caret at byte `cursor` is in, while its name is being
/// typed: after `{{` on the same line, with only name characters between.
pub fn open_placeholder(text: &str, cursor: usize) -> Option<OpenPlaceholder> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    let name_start = before
        .char_indices()
        .rev()
        .take_while(|&(_, c)| is_name_char(c))
        .last()
        .map_or(cursor, |(i, _)| i);
    if !before[..name_start].ends_with("{{") {
        return None;
    }
    let after = &text[cursor..];
    let rest = after
        .char_indices()
        .find(|&(_, c)| !is_name_char(c))
        .map_or(after.len(), |(i, _)| i);
    let end = if after[rest..].starts_with("}}") {
        cursor + rest + 2
    } else {
        cursor + rest
    };
    Some(OpenPlaceholder {
        typed: name_start..cursor,
        replace: name_start..end,
    })
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$')
}

/// Whether text between `{{` and `}}` is a variable name.
fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(is_name_char)
}

fn note(out: &mut Resolved, issue: Issue) {
    if !out.issues.contains(&issue) {
        out.issues.push(issue);
    }
}
