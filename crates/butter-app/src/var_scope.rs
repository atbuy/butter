//! The variables a request can use, for highlighting, completion and hover.
//!
//! A name is known when something defines it: the request, its folders, an
//! environment, the collection, the `.env` file, or something that sets it
//! while requests run (variables taken from a response, `setVar` in a
//! script). Values are shown as written; secrets never are.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Folder, Node};
use butter_core::dynamic;
use butter_core::model::{Defaults, KeyValue, Request};
use butter_core::vars::{dotenv, placeholders};
use gpui::{App, HighlightStyle, Hsla, SharedString, UnderlineStyle, px};
use gpui_component::ActiveTheme as _;
use gpui_component::input::TextDecoration;

use crate::theme;

/// How secrets are shown.
pub const MASK: &str = "••••••";

/// The prefix that reads the `.env` file and the app's environment.
const PROCESS_ENV: &str = "process.env.";

/// One place a variable is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// Where: "Request", "Folder Orders", "Environment Local", ….
    pub source: SharedString,
    /// The value as written, [`MASK`] for a secret, `None` when it's only
    /// known once requests run.
    pub value: Option<String>,
    /// `false` for an environment that isn't chosen: shown, but not used.
    pub active: bool,
    /// A dynamic value such as `$uuid`, made new each send; `source` says
    /// what it gives.
    pub dynamic: bool,
}

impl Definition {
    /// The value for menus and hovers: the value, or when it isn't known
    /// yet, why not.
    pub fn shown_value(&self) -> String {
        match &self.value {
            Some(value) => short_value(value),
            None if self.dynamic => "new each send".to_owned(),
            None => "set while running".to_owned(),
        }
    }
}

/// What a collection contributes to every request in it. Made once per
/// reading of the collection.
pub struct CollectionVars {
    collection: Arc<Collection>,
    /// Names set while requests run, with where, and the request that sets
    /// them when it's a request.
    set_later: BTreeMap<String, Vec<(SharedString, Option<PathBuf>)>>,
    /// The names in the collection's `.env` file.
    dotenv: Vec<String>,
}

impl CollectionVars {
    pub fn new(collection: Arc<Collection>) -> Self {
        let mut set_later: BTreeMap<String, Vec<(SharedString, Option<PathBuf>)>> = BTreeMap::new();
        let mut add = |name: &str, source: String, request: Option<&Path>| {
            let list = set_later.entry(name.to_owned()).or_default();
            let entry = (SharedString::from(source), request.map(Path::to_path_buf));
            if !list.contains(&entry) {
                list.push(entry);
            }
        };
        let mut defaults = |defaults: &Defaults, place: &str| {
            for pair in enabled(&defaults.vars_post_response) {
                add(&pair.name, format!("After each response in {place}"), None);
            }
            for script in [
                &defaults.script_pre_request,
                &defaults.script_post_response,
                &defaults.tests,
            ] {
                for name in script_sets(script.as_deref().unwrap_or_default()) {
                    add(&name, format!("Script in {place}"), None);
                }
            }
        };
        defaults(&collection.defaults, "the collection");
        visit_folders(&collection.items, &mut |folder| {
            defaults(&folder.defaults, &format!("folder {}", folder.name));
        });
        for (_, entry) in collection.requests() {
            let request = &entry.request;
            let path = Some(entry.path.as_path());
            for pair in enabled(&request.vars_post_response) {
                add(&pair.name, format!("After {}", request.name), path);
            }
            for script in [
                &request.script_pre_request,
                &request.script_post_response,
                &request.tests,
            ] {
                for name in script_sets(script.as_deref().unwrap_or_default()) {
                    add(&name, format!("Script in {}", request.name), path);
                }
            }
        }
        let dotenv = dotenv(&collection.root)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        Self {
            collection,
            set_later,
            dotenv,
        }
    }
}

impl CollectionVars {
    pub fn root(&self) -> &Path {
        &self.collection.root
    }

    /// The collection as read when these were worked out.
    pub fn collection(&self) -> &Arc<Collection> {
        &self.collection
    }
}

/// Calls `f` on every folder, outer folders first.
fn visit_folders(items: &[Node], f: &mut impl FnMut(&Folder)) {
    for node in items {
        if let Node::Folder(folder) = node {
            f(folder);
            visit_folders(&folder.items, f);
        }
    }
}

/// Adds the enabled variables of every environment, the chosen one first;
/// the others are listed but not used.
fn environment_vars(
    collection: &Collection,
    environment: Option<&str>,
    add: &mut impl FnMut(&str, SharedString, Option<String>, bool),
) {
    let chosen = |name: &str| environment.is_some_and(|e| e.eq_ignore_ascii_case(name));
    let (active, others): (Vec<_>, Vec<_>) = collection
        .environments
        .iter()
        .partition(|e| chosen(&e.name));
    for env in active.into_iter().chain(others) {
        let active = chosen(&env.name);
        let source: SharedString = if active {
            format!("Environment {}", env.name).into()
        } else {
            format!("Environment {}, not chosen", env.name).into()
        };
        for var in env.variables.iter().filter(|v| v.enabled) {
            let value = if var.secret {
                MASK.to_owned()
            } else {
                var.value.clone()
            };
            add(&var.name, source.clone(), Some(value), active);
        }
    }
}

fn enabled(pairs: &[KeyValue]) -> impl Iterator<Item = &KeyValue> {
    pairs.iter().filter(|p| p.enabled && !p.name.is_empty())
}

/// The names a script sets with `setVar("name", …)` or `setEnvVar("name", …)`.
pub fn script_sets(script: &str) -> Vec<String> {
    let mut names = Vec::new();
    for call in ["setVar(", "setEnvVar("] {
        let mut rest = script;
        while let Some(at) = rest.find(call) {
            rest = &rest[at + call.len()..];
            let arg = rest.trim_start();
            let Some(quote) = arg.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else {
                continue;
            };
            let arg = &arg[1..];
            if let Some(end) = arg.find(quote) {
                let name = &arg[..end];
                if !name.is_empty() && !names.iter().any(|n| n == name) {
                    names.push(name.to_owned());
                }
            }
        }
    }
    names
}

/// Whose variables a scope is worked out for, as now edited.
#[derive(Clone, Copy)]
enum Owner<'a> {
    /// The request at this path.
    Request(&'a Path, &'a Request),
    /// The settings of the folder at this path, or of the collection when
    /// the path is empty.
    Settings(&'a Path, &'a Defaults),
}

/// The variables one request, or one folder's settings, can use.
pub struct VarScope {
    shared: Arc<CollectionVars>,
    /// Every name with where it's set, highest priority first.
    vars: BTreeMap<String, Vec<Definition>>,
}

impl VarScope {
    /// The scope of the request at `path` (relative to the collection root),
    /// as `request` now reads, with `environment` chosen and the values
    /// `captured` from responses so far.
    pub fn new(
        shared: Arc<CollectionVars>,
        path: &Path,
        request: &Request,
        environment: Option<&str>,
        captured: &BTreeMap<String, String>,
    ) -> Self {
        Self::build(shared, Owner::Request(path, request), environment, captured)
    }

    /// The scope of the settings of the folder `dir`, or of the collection
    /// when `dir` is empty, as `defaults` now read: what their headers and
    /// auth can use.
    pub fn for_settings(
        shared: Arc<CollectionVars>,
        dir: &Path,
        defaults: &Defaults,
        environment: Option<&str>,
        captured: &BTreeMap<String, String>,
    ) -> Self {
        Self::build(
            shared,
            Owner::Settings(dir, defaults),
            environment,
            captured,
        )
    }

    fn build(
        shared: Arc<CollectionVars>,
        owner: Owner<'_>,
        environment: Option<&str>,
        captured: &BTreeMap<String, String>,
    ) -> Self {
        let mut vars: BTreeMap<String, Vec<Definition>> = BTreeMap::new();
        let mut add = |name: &str, source: SharedString, value: Option<String>, active: bool| {
            vars.entry(name.to_owned()).or_default().push(Definition {
                source,
                value,
                active,
                dynamic: false,
            });
        };
        let collection = &shared.collection;
        // Highest priority first: captured values, what sets them while
        // running, the request, its folders from the inside out, the
        // environments (the chosen one first), the collection.
        for (name, value) in captured {
            add(name, "Captured".into(), Some(value.clone()), true);
        }
        // This request's own entries are taken from `request`, which may
        // have edits not yet saved.
        let own_path = match owner {
            Owner::Request(path, _) => Some(path),
            Owner::Settings(..) => None,
        };
        for (name, sources) in &shared.set_later {
            for (source, from) in sources {
                if own_path.is_none() || from.as_deref() != own_path {
                    add(name, source.clone(), None, true);
                }
            }
        }
        // The folders the variables are inherited from, and the collection
        // variables as they now read.
        let (folders, collection_vars) = match owner {
            Owner::Request(path, request) => {
                for pair in enabled(&request.vars_post_response) {
                    add(&pair.name, "After this request".into(), None, true);
                }
                for name in [
                    &request.script_pre_request,
                    &request.script_post_response,
                    &request.tests,
                ]
                .into_iter()
                .flat_map(|s| script_sets(s.as_deref().unwrap_or_default()))
                {
                    add(&name, "Script in this request".into(), None, true);
                }
                for pair in enabled(&request.vars_pre_request) {
                    add(&pair.name, "Request".into(), Some(pair.value.clone()), true);
                }
                (
                    collection.folders_of(path),
                    &collection.defaults.vars_pre_request,
                )
            }
            Owner::Settings(dir, _) if dir.as_os_str().is_empty() => (Vec::new(), &Vec::new()),
            Owner::Settings(dir, defaults) => {
                let mut folders = collection.folders_of(dir);
                let name = match folders.last() {
                    Some(folder) if folder.path == dir => folders.pop().map(|f| f.name.clone()),
                    _ => None,
                }
                .unwrap_or_else(|| {
                    dir.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                });
                let source: SharedString = format!("Folder {name}").into();
                for pair in enabled(&defaults.vars_pre_request) {
                    add(&pair.name, source.clone(), Some(pair.value.clone()), true);
                }
                (folders, &collection.defaults.vars_pre_request)
            }
        };
        for folder in folders.into_iter().rev() {
            for pair in enabled(&folder.defaults.vars_pre_request) {
                let source = format!("Folder {}", folder.name).into();
                add(&pair.name, source, Some(pair.value.clone()), true);
            }
        }
        environment_vars(collection, environment, &mut add);
        let collection_vars = match owner {
            Owner::Settings(dir, defaults) if dir.as_os_str().is_empty() => {
                &defaults.vars_pre_request
            }
            _ => collection_vars,
        };
        for pair in enabled(collection_vars) {
            add(
                &pair.name,
                "Collection".into(),
                Some(pair.value.clone()),
                true,
            );
        }
        Self { shared, vars }
    }

    /// Where `name` is set, highest priority first. Empty when it isn't.
    pub fn definitions(&self, name: &str) -> Vec<Definition> {
        if let Some(key) = name.strip_prefix(PROCESS_ENV) {
            let source = if self.shared.dotenv.iter().any(|n| n == key) {
                ".env file"
            } else if std::env::var_os(key).is_some() {
                "App environment"
            } else {
                return Vec::new();
            };
            return vec![Definition {
                source: source.into(),
                value: Some(MASK.to_owned()),
                active: true,
                dynamic: false,
            }];
        }
        if let Some(defs) = self.vars.get(name) {
            return defs.clone();
        }
        dynamic::find(name).map_or_else(Vec::new, |d| {
            vec![Definition {
                source: d.description.into(),
                value: None,
                active: true,
                dynamic: true,
            }]
        })
    }

    /// `text` with each placeholder whose value is known put in, for
    /// showing what a request goes to. Secrets stay masked, and values only
    /// known while running stay placeholders. One level deep: a value that
    /// holds placeholders itself shows them.
    pub fn preview(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for placeholder in placeholders(text) {
            let defs = self.definitions(&placeholder.name);
            if let Some(value) = winner(&defs).and_then(|d| d.value.as_deref()) {
                out.push_str(&text[at..placeholder.range.start]);
                out.push_str(value);
                at = placeholder.range.end;
            }
        }
        out.push_str(&text[at..]);
        out
    }

    /// Whether a value is set for `name`, or will be while running.
    pub fn is_known(&self, name: &str) -> bool {
        self.definitions(name).iter().any(|d| d.active)
    }

    /// The names that complete `typed`: those starting with it first, then
    /// those containing it, case ignored. With each, the definition that
    /// wins.
    pub fn complete(&self, typed: &str) -> Vec<(String, Definition)> {
        let typed = typed.to_lowercase();
        let dotenv = self
            .shared
            .dotenv
            .iter()
            .map(|n| format!("{PROCESS_ENV}{n}"));
        // Dynamic values come last, after the collection's own names.
        let dynamic = dynamic::ALL.iter().map(|d| d.name.to_owned());
        let names: Vec<String> = self
            .vars
            .keys()
            .cloned()
            .chain(dotenv)
            .chain(dynamic)
            .collect();
        let mut starts = Vec::new();
        let mut contains = Vec::new();
        let mut seen = HashSet::new();
        for name in names {
            if !seen.insert(name.clone()) {
                continue;
            }
            let lower = name.to_lowercase();
            if lower.starts_with(&typed) {
                starts.push(name);
            } else if lower.contains(&typed) {
                contains.push(name);
            }
        }
        starts
            .into_iter()
            .chain(contains)
            .filter_map(|name| {
                let defs = self.definitions(&name);
                let winner = winner(&defs).or(defs.first())?.clone();
                Some((name, winner))
            })
            .collect()
    }
}

/// The definition whose value is used: the first one in use that has a value.
pub fn winner(defs: &[Definition]) -> Option<&Definition> {
    defs.iter().find(|d| d.active && d.value.is_some())
}

/// The colours of placeholders in `text`: known names in the variable
/// colour, unknown ones also underlined.
pub fn decorations(text: &str, scope: &VarScope, cx: &App) -> Vec<TextDecoration> {
    let variable = theme::colors(cx).variable;
    let warning = cx.theme().warning;
    placeholders(text)
        .into_iter()
        .map(|p| {
            let style = if scope.is_known(&p.name) {
                known_style(variable)
            } else {
                unknown_style(variable, warning)
            };
            TextDecoration::new(p.range, style)
        })
        .collect()
}

fn known_style(color: Hsla) -> HighlightStyle {
    HighlightStyle {
        color: Some(color),
        ..HighlightStyle::default()
    }
}

fn unknown_style(color: Hsla, warning: Hsla) -> HighlightStyle {
    HighlightStyle {
        color: Some(color),
        underline: Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(warning),
            wavy: true,
        }),
        ..HighlightStyle::default()
    }
}

/// A value on one line, shortened for menus.
pub fn short_value(value: &str) -> String {
    const MAX: usize = 48;
    let line: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if line.chars().count() > MAX {
        let cut: String = line.chars().take(MAX - 1).collect();
        format!("{cut}…")
    } else {
        line
    }
}

/// The hover text for a variable, as Markdown.
pub fn hover_markdown(name: &str, scope: &VarScope) -> String {
    let defs = scope.definitions(name);
    let mut text = format!("**{name}**\n\n");
    if defs.is_empty() {
        text.push_str("Not defined");
        return text;
    }
    let used = winner(&defs);
    for def in &defs {
        let value = match &def.value {
            Some(v) => format!("`{}`", short_value(v)),
            None => def.shown_value(),
        };
        let note =
            if def.active && def.value.is_some() && used.is_some_and(|w| !std::ptr::eq(w, def)) {
                " (overridden)"
            } else {
                ""
            };
        let _ = writeln!(text, "- {}: {value}{note}", def.source);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use butter_core::model::KeyValue;

    #[test]
    fn script_calls_name_variables() {
        let script = r#"
            vars.setVar("token", res.body.token);
            vars.setVar( 'userId' , 1);
            vars.setEnvVar(`region`, "eu");
            vars.setVar(name, 1);
            vars.setVar("token", 2);
        "#;
        assert_eq!(script_sets(script), ["token", "userId", "region"]);
    }

    fn shop() -> (Arc<CollectionVars>, Arc<Collection>) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter");
        let collection = Arc::new(Collection::open(root).unwrap());
        (
            Arc::new(CollectionVars::new(Arc::clone(&collection))),
            collection,
        )
    }

    fn request(collection: &Collection, path: &str) -> Request {
        collection
            .requests()
            .into_iter()
            .find(|(_, e)| e.path == Path::new(path))
            .unwrap()
            .1
            .request
            .clone()
    }

    fn sources(scope: &VarScope, name: &str) -> Vec<(String, Option<String>)> {
        scope
            .definitions(name)
            .into_iter()
            .map(|d| (d.source.to_string(), d.value))
            .collect()
    }

    #[test]
    fn every_place_a_name_is_set_is_listed_by_priority() {
        let (vars, collection) = shop();
        let path = Path::new("orders/list-orders.butter");
        let mut list = request(&collection, "orders/list-orders.butter");
        list.vars_pre_request.push(KeyValue::new("pageSize", "10"));
        let scope = VarScope::new(vars, path, &list, Some("staging"), &BTreeMap::new());
        assert_eq!(
            sources(&scope, "pageSize"),
            [
                ("Request".into(), Some("10".into())),
                ("Folder Orders".into(), Some("20".into())),
                ("Collection".into(), Some("50".into())),
            ]
        );
        // The chosen environment comes first. Secrets are never shown;
        // values known only once requests run say so.
        assert_eq!(
            sources(&scope, "password"),
            [
                ("Environment Staging".into(), Some(MASK.into())),
                (
                    "Environment local, not chosen".into(),
                    Some("dev-pass".into())
                ),
            ]
        );
        assert_eq!(sources(&scope, "token"), [("After Log in".into(), None)]);
        assert!(!scope.is_known("nope"));
        // Disabled variables don't count.
        assert!(!scope.is_known("debug"));
    }

    #[test]
    fn only_the_chosen_environment_and_captured_values_count() {
        let (vars, collection) = shop();
        let path = Path::new("health.butter");
        let health = request(&collection, "health.butter");
        let none = BTreeMap::new();
        // Without an environment, its names are listed but not known.
        let scope = VarScope::new(Arc::clone(&vars), path, &health, None, &none);
        assert!(!scope.is_known("baseUrl"));
        assert_eq!(
            sources(&scope, "baseUrl")[0].0,
            "Environment local, not chosen"
        );
        assert!(winner(&scope.definitions("baseUrl")).is_none());
        // A captured value wins over everything, and comes with its value.
        let captured = BTreeMap::from([("token".to_owned(), "t0k".to_owned())]);
        let scope = VarScope::new(vars, path, &health, Some("LOCAL"), &captured);
        assert!(scope.is_known("baseUrl"));
        let token = scope.definitions("token");
        assert_eq!(token[0].source, "Captured");
        assert_eq!(winner(&token).unwrap().value.as_deref(), Some("t0k"));
    }

    #[test]
    fn a_request_s_own_response_variables_come_from_its_edits() {
        let (vars, collection) = shop();
        let path = Path::new("auth/login.butter");
        let mut login = request(&collection, "auth/login.butter");
        login.vars_post_response.clear();
        let none = BTreeMap::new();
        let scope = VarScope::new(Arc::clone(&vars), path, &login, None, &none);
        assert!(!scope.is_known("token"));
        // Other requests still see it.
        let health = request(&collection, "health.butter");
        let scope = VarScope::new(vars, Path::new("health.butter"), &health, None, &none);
        assert!(scope.is_known("token"));
    }

    #[test]
    fn completion_puts_names_starting_with_the_text_first() {
        let (vars, collection) = shop();
        let health = request(&collection, "health.butter");
        let scope = VarScope::new(
            vars,
            Path::new("health.butter"),
            &health,
            Some("local"),
            &BTreeMap::new(),
        );
        let names: Vec<String> = scope.complete("e").into_iter().map(|(n, _)| n).collect();
        // Nothing starts with "e"; every name containing it follows.
        assert!(names.contains(&"username".to_owned()), "{names:?}");
        assert!(names.contains(&"pageSize".to_owned()), "{names:?}");
        let names: Vec<String> = scope.complete("p").into_iter().map(|(n, _)| n).collect();
        assert_eq!(&names[..2], ["pageSize", "password"]);
        assert!(names[2..].contains(&"apiVersion".to_owned()));
    }

    #[test]
    fn dynamic_values_are_known_and_completed_with_what_they_give() {
        let (vars, collection) = shop();
        let health = request(&collection, "health.butter");
        let scope = VarScope::new(
            vars,
            Path::new("health.butter"),
            &health,
            Some("local"),
            &BTreeMap::new(),
        );
        assert!(scope.is_known("$uuid"));
        assert!(!scope.is_known("$nope"));
        let found = scope.complete("$uu");
        let (name, def) = &found[0];
        assert_eq!(name, "$uuid");
        assert_eq!(def.shown_value(), "new each send");
        assert_eq!(def.source.as_ref(), "A random UUID (version 4)");
        // The collection's own names come before them.
        let names: Vec<String> = scope.complete("a").into_iter().map(|(n, _)| n).collect();
        let first_dynamic = names.iter().position(|n| n.starts_with('$')).unwrap();
        assert!(names[first_dynamic..].iter().all(|n| n.starts_with('$')));
        assert!(first_dynamic > 0);
        assert_eq!(
            hover_markdown("$timestamp", &scope),
            "**$timestamp**\n\n- The Unix time now, in seconds: new each send\n"
        );
    }

    #[test]
    fn long_values_are_cut_on_one_line() {
        assert_eq!(short_value("a\nb"), "a b");
        let long = "x".repeat(60);
        assert_eq!(short_value(&long).chars().count(), 48);
        assert!(short_value(&long).ends_with('…'));
    }
}
