//! Editing one environment file and saving only what changed.
//!
//! An environment file lists plain variables with their values, and secret
//! variables by name only: a secret's value is kept on the machine (see
//! [`crate::secrets`]) and is never written here. A secret that still has a
//! value in the file, written there by hand or by another program, loses it
//! the next time the environment is saved.

use std::path::{Path, PathBuf};

use super::apply::{copy_parts, sync_pairs};
use super::request_file::{Doc, RequestFile};
use super::{FileError, bru_map, butter_map, oc_map};
use crate::bru::{Block, Document};
use crate::butter;
use crate::model::{Environment, KeyValue, Variable};

/// The `.bru` block of plain variables and the list of secret names.
const BRU_VARS: &str = "vars";
const BRU_SECRETS: &str = "vars:secret";

/// The environment's colour: a key in `.butter` files, and a line of its own
/// after the blocks in `.bru` files.
const COLOR: &str = "color";

/// An environment file opened for editing.
#[derive(Debug, Clone)]
pub struct EnvironmentFile {
    file: RequestFile,
}

impl EnvironmentFile {
    /// Reads and parses an environment file: a `.bru` file as `.bru`, a
    /// `.yml` file as OpenCollection YAML, anything else as a `.butter` file.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't valid.
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, FileError> {
        RequestFile::open(path).map(|file| Self { file })
    }

    /// A file holding `text`, not written yet.
    pub(super) fn unsaved(path: PathBuf, text: &str) -> Result<Self, FileError> {
        RequestFile::unsaved(path, text).map(|file| Self { file })
    }

    /// The file's text, with unsaved edits.
    pub(super) fn text(&self) -> String {
        self.file.doc.to_string()
    }

    /// Where the file is.
    pub fn path(&self) -> &Path {
        self.file.path()
    }

    /// The environment's name: the file name without its extension.
    pub fn name(&self) -> String {
        self.path()
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned())
    }

    /// The environment as it currently stands, including unsaved edits.
    /// Secrets have the value written in the file, which is usually none.
    pub fn environment(&self) -> Environment {
        let name = self.name();
        match &self.file.doc {
            Doc::Bru(doc) => bru_map::environment(doc, &name),
            Doc::Yaml(doc) => oc_map::environment(doc, &mut oc_map::Reader::new(), &name),
            Doc::Butter(_) => match self.file.butter_parsed() {
                Some(parsed) => {
                    let mut reader = butter_map::Reader::new(parsed.raw());
                    butter_map::environment(&parsed, &mut reader, &name)
                }
                None => Environment {
                    name,
                    color: None,
                    variables: Vec::new(),
                },
            },
        }
    }

    /// Makes the file hold `environment`'s variables and colour, rewriting only the
    /// parts that differ. Secret values are left out. The name is the file's
    /// and isn't changed here. Call [`EnvironmentFile::save`] to write it.
    ///
    /// # Panics
    ///
    /// Never: the file written out in full, which parts are copied from, is
    /// always valid TOML.
    pub fn set_environment(&mut self, environment: &Environment) {
        let old = self.environment();
        let (old_plain, old_secrets) = split(&old.variables);
        let (new_plain, new_secrets) = split(&environment.variables);
        // A secret with its value in the file counts as a change, so saving
        // takes the value out.
        let leaked = old
            .variables
            .iter()
            .any(|v| v.secret && !v.value.is_empty());
        match &mut self.file.doc {
            Doc::Yaml(_) => {
                // The name written is the file's in both, so it stays as the
                // file has it.
                let named = |env: &Environment| {
                    oc_map::environment_value(&Environment {
                        name: old.name.clone(),
                        color: env.color.clone(),
                        variables: env.variables.clone(),
                    })
                };
                let (before, after) = (named(&old), named(environment));
                self.file.edit_yaml(|doc| {
                    doc.update(&[] as &[&str], &before, &after)?;
                    // Take out values written in the file for secrets.
                    loop {
                        let leaked = doc.get(&["variables"]).and_then(|vars| {
                            vars.items().position(|v| {
                                v.get("secret").and_then(crate::yaml::Node::as_bool) == Some(true)
                                    && v.get("value").is_some()
                            })
                        });
                        let Some(i) = leaked else { break };
                        doc.remove(&[
                            crate::yaml::Seg::Key("variables"),
                            crate::yaml::Seg::Index(i),
                            crate::yaml::Seg::Key("value"),
                        ])?;
                    }
                    Ok(())
                });
            }
            Doc::Bru(doc) => {
                if old_plain != new_plain || leaked {
                    sync_bru_vars(doc, &new_plain);
                }
                if old_secrets != new_secrets {
                    sync_bru_secrets(doc, &new_secrets);
                }
                if old.color != environment.color {
                    doc.set_line(COLOR, environment.color.as_deref());
                }
            }
            Doc::Butter(file) => {
                let canonical: toml_edit::DocumentMut = butter::write::environment(environment)
                    .parse()
                    .expect("Butter writes valid TOML");
                let doc = file.document_mut();
                let parts = [
                    ("vars", old_plain != new_plain || leaked),
                    ("secrets", old_secrets != new_secrets),
                    (COLOR, old.color != environment.color),
                ];
                let had = parts.map(|(key, _)| doc.contains_key(key));
                copy_parts(doc, &canonical, &parts);
                // Parts are a blank line apart, also when one is added after
                // another it is usually written before.
                let first = doc.iter().next().map(|(key, _)| key.to_owned());
                for ((key, _), had) in parts.into_iter().zip(had) {
                    if had || first.as_deref() == Some(key) {
                        continue;
                    }
                    if let Some(mut key) = doc.key_mut(key) {
                        key.leaf_decor_mut().set_prefix("\n");
                    }
                }
            }
        }
    }

    /// Whether there are edits that haven't been saved.
    pub fn is_modified(&self) -> bool {
        self.file.is_modified()
    }

    /// Writes the file if it has unsaved edits, never leaving it
    /// half-written.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn save(&mut self) -> Result<(), FileError> {
        self.file.save()
    }
}

/// The plain variables as pairs, and the secrets as names with whether
/// they are on, each in order.
fn split(variables: &[Variable]) -> (Vec<KeyValue>, Vec<(String, bool)>) {
    let plain = variables
        .iter()
        .filter(|v| !v.secret)
        .map(|v| KeyValue {
            name: v.name.clone(),
            value: v.value.clone(),
            enabled: v.enabled,
        })
        .collect();
    let secrets = variables
        .iter()
        .filter(|v| v.secret)
        .map(|v| (v.name.clone(), v.enabled))
        .collect();
    (plain, secrets)
}

/// Makes the `vars` block hold exactly `pairs`. A new block goes before the
/// secrets, where it is usually written.
fn sync_bru_vars(doc: &mut Document, pairs: &[KeyValue]) {
    if !pairs.is_empty() && doc.block(BRU_VARS).is_none() {
        if doc.block(BRU_SECRETS).is_some() {
            doc.insert_block_before(BRU_SECRETS, Block::dict(BRU_VARS));
        } else {
            doc.push_block(Block::dict(BRU_VARS));
        }
    }
    sync_pairs(doc, BRU_VARS, pairs);
}

/// Makes the `vars:secret` list hold exactly these names. Names already in
/// it keep their line; new ones are added at the end.
fn sync_bru_secrets(doc: &mut Document, secrets: &[(String, bool)]) {
    if secrets.is_empty() {
        doc.remove_block(BRU_SECRETS);
        return;
    }
    let raw = |(name, enabled): &(String, bool)| {
        if *enabled {
            name.clone()
        } else {
            format!("~{name}")
        }
    };
    let Some(list) = doc.block_mut(BRU_SECRETS).and_then(Block::as_list_mut) else {
        let values: Vec<String> = secrets.iter().map(raw).collect();
        doc.remove_block(BRU_SECRETS);
        doc.push_block(Block::list(BRU_SECRETS, values.iter().map(String::as_str)));
        return;
    };
    let present: Vec<String> = list.items().map(|i| i.value().to_owned()).collect();
    for name in &present {
        if !secrets.iter().any(|(n, _)| n == name) {
            list.remove(name);
        }
    }
    for secret in secrets {
        if present.contains(&secret.0) {
            list.set_enabled(&secret.0, secret.1);
        } else {
            list.push(&raw(secret));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn write(dir: &tempfile::TempDir, name: &str, text: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, text).unwrap();
        path
    }

    /// Opens `text` as `name`, edits the environment, and returns the text
    /// that would be saved.
    fn edit(name: &str, text: &str, change: impl FnOnce(&mut Environment)) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = write(&dir, name, text);
        let mut file = EnvironmentFile::open(&path).unwrap();
        let mut env = file.environment();
        change(&mut env);
        file.set_environment(&env);
        file.save().unwrap();
        fs::read_to_string(&path).unwrap()
    }

    fn var<'a>(env: &'a mut Environment, name: &str) -> &'a mut Variable {
        env.variables.iter_mut().find(|v| v.name == name).unwrap()
    }

    const BRU: &str = "vars {\n  baseUrl: https://a.test\n  ~debug: true\n}\nvars:secret [\n  password,\n  token\n]\n";
    const BUTTER: &str = "vars = [\n  { name = \"baseUrl\", value = \"https://a.test\" },\n  { name = \"debug\", value = \"true\", enabled = false },\n]\n\n# Kept in the keyring.\nsecrets = [\"password\", \"token\"]\n";

    #[test]
    fn nothing_changed_writes_the_same_bytes() {
        assert_eq!(edit("a.bru", BRU, |_| {}), BRU);
        assert_eq!(edit("a.butter", BUTTER, |_| {}), BUTTER);
    }

    #[test]
    fn one_value_is_one_line() {
        let set = |env: &mut Environment| var(env, "baseUrl").value = "https://b.test".into();
        assert_eq!(
            edit("a.bru", BRU, set),
            BRU.replace("https://a.test", "https://b.test")
        );
        assert_eq!(
            edit("a.butter", BUTTER, set),
            BUTTER.replace("https://a.test", "https://b.test")
        );
    }

    #[test]
    fn secrets_are_named_never_valued() {
        let make_secret = |env: &mut Environment| {
            let v = var(env, "baseUrl");
            v.secret = true;
            v.value = "hidden".into();
            env.variables.push(Variable {
                name: "apiKey".into(),
                value: "ak_123".into(),
                enabled: false,
                secret: true,
            });
        };
        let bru = edit("a.bru", BRU, make_secret);
        assert_eq!(
            bru,
            "vars {\n  ~debug: true\n}\nvars:secret [\n  password,\n  token,\n  baseUrl,\n  ~apiKey\n]\n"
        );
        let butter = edit("a.butter", BUTTER, make_secret);
        assert!(!butter.contains("hidden") && !butter.contains("ak_123"));
        assert!(butter.contains(
            "# Kept in the keyring.\nsecrets = [\"baseUrl\", \"password\", \"token\", { name = \"apiKey\", enabled = false }]\n"
        ));
        // And it reads back the same.
        let dir = tempfile::tempdir().unwrap();
        let env = EnvironmentFile::open(write(&dir, "a.butter", &butter))
            .unwrap()
            .environment();
        let api_key = env.variables.iter().find(|v| v.name == "apiKey").unwrap();
        assert!(api_key.secret && !api_key.enabled);
    }

    #[test]
    fn switching_secrets_off_and_back_to_plain() {
        let bru = edit("a.bru", BRU, |env| {
            var(env, "token").enabled = false;
            let p = var(env, "password");
            p.secret = false;
            p.value = "pw".into();
        });
        assert_eq!(
            bru,
            "vars {\n  baseUrl: https://a.test\n  ~debug: true\n  password: pw\n}\nvars:secret [\n  ~token\n]\n"
        );
        let none_left = edit("a.bru", BRU, |env| env.variables.retain(|v| !v.secret));
        assert_eq!(
            none_left,
            "vars {\n  baseUrl: https://a.test\n  ~debug: true\n}\n"
        );
    }

    #[test]
    fn a_secret_value_in_the_file_is_taken_out() {
        let leaky = "vars {\n  host: a\n  password: hunter2\n}\nvars:secret [\n  password\n]\n";
        let dir = tempfile::tempdir().unwrap();
        let mut file = EnvironmentFile::open(write(&dir, "a.bru", leaky)).unwrap();
        let env = file.environment();
        assert_eq!(env.variables[1].value, "hunter2");
        file.set_environment(&env);
        assert!(file.is_modified());
        file.save().unwrap();
        assert_eq!(
            fs::read_to_string(file.path()).unwrap(),
            "vars {\n  host: a\n}\nvars:secret [\n  password\n]\n"
        );
    }

    #[test]
    fn a_color_is_one_line() {
        let set = |env: &mut Environment| env.color = Some("#CE4F3B".into());
        let recolor = |env: &mut Environment| {
            assert_eq!(env.color.as_deref(), Some("#CE4F3B"));
            env.color = Some("#2E8A54".into());
        };
        let clear = |env: &mut Environment| env.color = None;

        let bru = edit("a.bru", BRU, set);
        assert_eq!(bru, format!("{BRU}color: #CE4F3B\n"));
        assert_eq!(edit("a.bru", &bru, |_| {}), bru);
        assert_eq!(
            edit("a.bru", &bru, recolor),
            format!("{BRU}color: #2E8A54\n")
        );
        assert_eq!(edit("a.bru", &bru, clear), BRU);

        let butter = edit("a.butter", BUTTER, set);
        assert_eq!(butter, format!("{BUTTER}\ncolor = \"#CE4F3B\"\n"));
        assert_eq!(
            edit("a.butter", &butter, recolor),
            format!("{BUTTER}\ncolor = \"#2E8A54\"\n")
        );
        assert_eq!(edit("a.butter", &butter, clear), BUTTER);

        let yaml = "name: a\nvariables:\n  - name: host\n    value: b\n";
        let colored = edit("a.yml", yaml, set);
        assert!(colored.contains("color: \"#CE4F3B\"\n"), "{colored}");
        assert_eq!(
            edit("a.yml", &colored, recolor),
            colored.replace("#CE4F3B", "#2E8A54")
        );
        assert_eq!(edit("a.yml", &colored, clear), yaml);
    }

    #[test]
    fn a_color_keeps_line_endings_and_what_is_around_it() {
        let set = |env: &mut Environment| env.color = Some("#CE4F3B".into());
        assert_eq!(
            edit("a.bru", "vars {\r\n  a: b\r\n}", set),
            "vars {\r\n  a: b\r\n}\r\ncolor: #CE4F3B\r\n"
        );
        assert_eq!(
            edit(
                "a.bru",
                "color: #111111\n\nvars {\n  color: inner\n}\n",
                set
            ),
            "color: #CE4F3B\n\nvars {\n  color: inner\n}\n"
        );
        // Only the line outside the blocks is the environment's.
        let inside = "vars {\n  color: inner\n}\n";
        edit("a.bru", inside, |env| assert_eq!(env.color, None));
        edit("a.bru", "color:\n", |env| assert_eq!(env.color, None));
    }

    #[test]
    fn variables_added_after_a_color_stand_apart_from_it() {
        let colored = edit("a.butter", "", |env| env.color = Some("#CE4F3B".into()));
        assert_eq!(colored, "color = \"#CE4F3B\"\n");
        let host = Variable {
            name: "host".into(),
            value: "a".into(),
            enabled: true,
            secret: false,
        };
        assert_eq!(
            edit("a.butter", &colored, |env| env.variables.push(host)),
            "color = \"#CE4F3B\"\n\nvars = [\n  { name = \"host\", value = \"a\" },\n]\n"
        );
    }

    #[test]
    fn new_blocks_go_where_they_belong() {
        let only_secrets = "vars:secret [\n  password\n]\n";
        let added = edit("a.bru", only_secrets, |env| {
            env.variables.insert(
                0,
                Variable {
                    name: "host".into(),
                    value: "a".into(),
                    enabled: true,
                    secret: false,
                },
            );
        });
        assert_eq!(
            added,
            "vars {\n  host: a\n}\n\nvars:secret [\n  password\n]\n"
        );
        let empty = edit("a.butter", "", |env| {
            env.variables.push(Variable {
                name: "host".into(),
                value: "a".into(),
                enabled: true,
                secret: false,
            });
            env.variables.push(Variable {
                name: "key".into(),
                value: "v".into(),
                enabled: true,
                secret: true,
            });
        });
        assert_eq!(
            empty,
            "vars = [\n  { name = \"host\", value = \"a\" },\n]\n\nsecrets = [\"key\"]\n"
        );
    }
}
