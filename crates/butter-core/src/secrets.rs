//! Where secret values are kept: never in the collection files.
//!
//! A variable marked secret keeps only its name in the collection. Its value
//! lives on the machine, in one of these stores:
//!
//! - [`KeyringStore`]: the OS keyring (Secret Service on Linux, such as GNOME
//!   Keyring or `KWallet`). Used whenever one is running.
//! - [`FileStore`]: `.butter/secrets.json` inside the collection, encrypted
//!   with a key kept in the user's data folder, in a folder Git is told to
//!   ignore. Used when there is no keyring, such as on a server or in a
//!   container.
//! - [`MemoryStore`]: values held in memory, for tests and one-off runs.
//!
//! [`open`] picks the keyring when it is available and the file otherwise.
//! The secrets of a protected environment are kept apart from all of these:
//! see [`crate::protect`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, Generate, Key, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::model::Environment;
use crate::protect::Protection;

/// Butter's folder of per-machine files inside a collection.
pub const LOCAL_DIR: &str = ".butter";
pub(crate) const SECRETS_FILE: &str = "secrets.json";
const KEYRING_SERVICE: &str = "butter";

/// Why a secret couldn't be read or written.
#[derive(Debug)]
pub enum SecretError {
    Keyring(keyring::Error),
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Format {
        path: PathBuf,
        source: serde_json::Error,
    },
    /// The secrets file was written by a newer Butter.
    Unsupported {
        path: PathBuf,
    },
    /// The secrets file can't be decrypted: the key is wrong or the file was changed.
    Decrypt {
        path: PathBuf,
    },
    /// The encryption key can't be used.
    Key {
        path: PathBuf,
        reason: String,
    },
    /// The environment is protected, and not unlocked here (see
    /// [`crate::protect`]).
    Locked {
        environment: String,
    },
    WrongPassword,
    NotProtected {
        environment: String,
    },
    /// The environment is protected now, but its secrets couldn't be removed
    /// from where they were.
    LeftBehind {
        environment: String,
        place: String,
        reason: String,
    },
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SecretError::Keyring(err) => write!(f, "the keyring failed: {err}"),
            SecretError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            SecretError::Format { path, source } => {
                write!(f, "{} is not valid: {source}", path.display())
            }
            SecretError::Unsupported { path } => write!(
                f,
                "{} was written by a newer version of Butter",
                path.display()
            ),
            SecretError::Decrypt { path } => write!(
                f,
                "{} can't be decrypted: it was changed, or encrypted with another key",
                path.display()
            ),
            SecretError::Key { path, reason } => {
                write!(
                    f,
                    "the secrets key {} can't be used: {reason}",
                    path.display()
                )
            }
            SecretError::Locked { environment } => write!(
                f,
                "{environment} is protected, so its secrets are only for sending requests in the app, once unlocked"
            ),
            SecretError::WrongPassword => write!(f, "the password is wrong"),
            SecretError::NotProtected { environment } => {
                write!(f, "{environment} isn't protected")
            }
            SecretError::LeftBehind {
                environment,
                place,
                reason,
            } => write!(
                f,
                "{environment} is protected, but its secrets are still in {place} too: {reason}"
            ),
        }
    }
}

impl std::error::Error for SecretError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SecretError::Keyring(err) => Some(err),
            SecretError::Io { source, .. } => Some(source),
            SecretError::Format { source, .. } => Some(source),
            SecretError::Unsupported { .. }
            | SecretError::Decrypt { .. }
            | SecretError::Key { .. }
            | SecretError::Locked { .. }
            | SecretError::WrongPassword
            | SecretError::NotProtected { .. }
            | SecretError::LeftBehind { .. } => None,
        }
    }
}

/// A place to keep secret values, per environment.
pub trait SecretStore: Send + Sync {
    /// The value of a secret, or `None` when it isn't set.
    ///
    /// # Errors
    ///
    /// Returns an error when the store can't be read.
    fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError>;

    /// Sets the value of a secret.
    ///
    /// # Errors
    ///
    /// Returns an error when the store can't be written.
    fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError>;

    /// Removes a secret. Removing one that isn't set is not an error.
    ///
    /// # Errors
    ///
    /// Returns an error when the store can't be written.
    fn delete(&self, environment: &str, name: &str) -> Result<(), SecretError>;

    /// Where the values are kept, for messages such as
    /// "not set on this machine (stored in the OS keyring)".
    fn describe(&self) -> String;
}

/// A shared store is a store.
impl<T: SecretStore + ?Sized> SecretStore for std::sync::Arc<T> {
    fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError> {
        (**self).get(environment, name)
    }

    fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError> {
        (**self).set(environment, name, value)
    }

    fn delete(&self, environment: &str, name: &str) -> Result<(), SecretError> {
        (**self).delete(environment, name)
    }

    fn describe(&self) -> String {
        (**self).describe()
    }
}

/// Opens the store for a collection: the OS keyring if one is running,
/// otherwise the collection's `.butter/secrets.json`. The secrets of
/// protected environments are refused (see [`crate::protect`]).
pub fn open(collection_root: &Path) -> Box<dyn SecretStore> {
    open_with(collection_root, &Protection::new(collection_root))
}

/// As [`open`], with the environments unlocked in `protection` available.
pub fn open_with(collection_root: &Path, protection: &Protection) -> Box<dyn SecretStore> {
    protection.guard(places(collection_root).swap_remove(0))
}

/// Everywhere a collection's secrets may be, without what protects them: the
/// store in use first, then a secrets file from before there was a keyring.
pub fn places(collection_root: &Path) -> Vec<Box<dyn SecretStore>> {
    let keyring = KeyringStore::new(collection_root);
    let file = FileStore::new(collection_root);
    if !keyring.is_available() {
        return vec![Box::new(file)];
    }
    let mut places: Vec<Box<dyn SecretStore>> = vec![Box::new(keyring)];
    if file.path().exists() {
        places.push(Box::new(file));
    }
    places
}

/// Secrets in the OS keyring, under the service name `butter`.
///
/// Each secret is stored as `<collection folder>/<environment>/<name>`, so
/// collections and environments never share values by accident.
#[derive(Debug, Clone)]
pub struct KeyringStore {
    collection: String,
}

impl KeyringStore {
    pub fn new(collection_root: &Path) -> Self {
        let root = collection_root
            .canonicalize()
            .unwrap_or_else(|_| collection_root.to_path_buf());
        Self {
            collection: root.to_string_lossy().into_owned(),
        }
    }

    fn entry(&self, environment: &str, name: &str) -> Result<keyring::Entry, SecretError> {
        let user = format!("{}/{environment}/{name}", self.collection);
        keyring::Entry::new(KEYRING_SERVICE, &user).map_err(SecretError::Keyring)
    }

    /// Whether a keyring is running and answering.
    pub fn is_available(&self) -> bool {
        matches!(
            self.entry("", "availability-check")
                .and_then(|e| e.get_password().map_err(SecretError::Keyring)),
            Ok(_) | Err(SecretError::Keyring(keyring::Error::NoEntry))
        )
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError> {
        match self.entry(environment, name)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(SecretError::Keyring(err)),
        }
    }

    fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError> {
        self.entry(environment, name)?
            .set_password(value)
            .map_err(SecretError::Keyring)
    }

    fn delete(&self, environment: &str, name: &str) -> Result<(), SecretError> {
        match self.entry(environment, name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(SecretError::Keyring(err)),
        }
    }

    fn describe(&self) -> String {
        "the OS keyring".to_owned()
    }
}

type Values = BTreeMap<String, BTreeMap<String, String>>;

/// Secrets in `<collection>/.butter/secrets.json`, encrypted.
///
/// The values are encrypted with XChaCha20-Poly1305 using a random 256-bit
/// key kept outside every collection, in `$XDG_DATA_HOME/butter/secrets.key`
/// (usually `~/.local/share/butter/secrets.key`). The key is created on first
/// use and is readable only by its owner, so a copy of the secrets file alone
/// reveals nothing, and a changed file is detected rather than misread.
///
/// The secrets file is also readable only by its owner, and the `.butter`
/// folder gets its own `.gitignore` so it is never committed.
#[derive(Debug)]
pub struct FileStore {
    path: PathBuf,
    key_path: Option<PathBuf>,
    lock: Mutex<()>,
}

impl FileStore {
    /// The store for a collection, using this user's key.
    pub fn new(collection_root: &Path) -> Self {
        Self {
            path: collection_root.join(LOCAL_DIR).join(SECRETS_FILE),
            key_path: default_key_path(),
            lock: Mutex::new(()),
        }
    }

    /// The store for a collection, using the key in `key_path`.
    pub fn with_key_file(collection_root: &Path, key_path: &Path) -> Self {
        Self {
            key_path: Some(key_path.to_path_buf()),
            ..Self::new(collection_root)
        }
    }

    /// The file the secrets are kept in.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file the encryption key is kept in, if a location is known.
    pub fn key_path(&self) -> Option<&Path> {
        self.key_path.as_deref()
    }

    fn read(&self) -> Result<Values, SecretError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Values::new()),
            Err(source) => return Err(self.io_err(source)),
        };
        let envelope: Envelope =
            serde_json::from_str(&text).map_err(|source| SecretError::Format {
                path: self.path.clone(),
                source,
            })?;
        if envelope.format != FORMAT || envelope.version != VERSION {
            return Err(SecretError::Unsupported {
                path: self.path.clone(),
            });
        }
        let key = self.load_key(false)?;
        let damaged = || SecretError::Decrypt {
            path: self.path.clone(),
        };
        let nonce = BASE64.decode(&envelope.nonce).map_err(|_| damaged())?;
        let nonce = XNonce::try_from(nonce.as_slice()).map_err(|_| damaged())?;
        let data = BASE64.decode(&envelope.data).map_err(|_| damaged())?;
        let plain = Zeroizing::new(
            XChaCha20Poly1305::new(&key)
                .decrypt(
                    &nonce,
                    Payload {
                        msg: &data,
                        aad: AAD,
                    },
                )
                .map_err(|_| damaged())?,
        );
        serde_json::from_slice(&plain).map_err(|_| damaged())
    }

    fn write(&self, values: &Values) -> Result<(), SecretError> {
        if values.is_empty() {
            return match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(source) => Err(self.io_err(source)),
            };
        }
        let key = self.load_key(true)?;
        let plain =
            Zeroizing::new(serde_json::to_vec(values).expect("string maps always serialize"));
        let nonce = XNonce::generate();
        let data = XChaCha20Poly1305::new(&key)
            .encrypt(
                &nonce,
                Payload {
                    msg: &plain,
                    aad: AAD,
                },
            )
            .expect("encrypting in memory never fails");
        let envelope = Envelope {
            format: FORMAT.to_owned(),
            version: VERSION,
            cipher: CIPHER.to_owned(),
            nonce: BASE64.encode(nonce),
            data: BASE64.encode(data),
        };
        let mut text =
            serde_json::to_string_pretty(&envelope).expect("plain structs always serialize");
        text.push('\n');

        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(|e| self.io_err(e))?;
        ensure_ignored(dir).map_err(|e| self.io_err(e))?;
        write_private(&self.path, text.as_bytes()).map_err(|e| self.io_err(e))
    }

    /// Reads the key, creating it first when `create` is set and there is none.
    fn load_key(&self, create: bool) -> Result<Key<XChaCha20Poly1305>, SecretError> {
        let Some(path) = &self.key_path else {
            return Err(SecretError::Key {
                path: PathBuf::from("secrets.key"),
                reason: "neither XDG_DATA_HOME nor HOME is set, so there is no place for it".into(),
            });
        };
        let key_err = |reason: String| SecretError::Key {
            path: path.clone(),
            reason,
        };
        let text = match fs::read_to_string(path) {
            Ok(text) => Zeroizing::new(text),
            Err(err) if err.kind() == io::ErrorKind::NotFound && create => {
                return create_key(path).map_err(|e| key_err(e.to_string()));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(key_err(format!(
                    "it is missing, so {} can't be decrypted; delete that file and set the secrets again",
                    self.path.display()
                )));
            }
            Err(err) => return Err(key_err(err.to_string())),
        };
        check_private(path).map_err(key_err)?;
        let bytes = Zeroizing::new(
            BASE64
                .decode(text.trim())
                .map_err(|_| key_err("it is not a valid key".into()))?,
        );
        Key::<XChaCha20Poly1305>::try_from(bytes.as_slice())
            .map_err(|_| key_err("it is not a valid key".into()))
    }

    fn io_err(&self, source: io::Error) -> SecretError {
        SecretError::Io {
            path: self.path.clone(),
            source,
        }
    }
}

const FORMAT: &str = "butter-secrets";
const VERSION: u32 = 1;
const CIPHER: &str = "xchacha20-poly1305";
/// Ties the encrypted data to this format, so it can't be passed off as something else.
const AAD: &[u8] = b"butter-secrets v1";
const KEY_FILE: &str = "secrets.key";

/// The secrets file as stored on disk.
#[derive(Serialize, Deserialize)]
struct Envelope {
    format: String,
    version: u32,
    cipher: String,
    nonce: String,
    data: String,
}

/// `$XDG_DATA_HOME/butter/secrets.key`, or `~/.local/share/butter/secrets.key`.
fn default_key_path() -> Option<PathBuf> {
    Some(data_dir()?.join(KEY_FILE))
}

/// `$XDG_DATA_HOME/butter`, or `~/.local/share/butter`.
pub(crate) fn data_dir() -> Option<PathBuf> {
    let non_empty = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let data = non_empty("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| non_empty("HOME").map(|home| PathBuf::from(home).join(".local/share")))?;
    Some(data.join("butter"))
}

/// Creates a new random key, readable only by its owner. If another process
/// created one at the same moment, that one is used instead.
fn create_key(path: &Path) -> io::Result<Key<XChaCha20Poly1305>> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let key = Key::<XChaCha20Poly1305>::generate();
    let mut text = Zeroizing::new(BASE64.encode(key));
    text.push('\n');
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            Ok(key)
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let text = Zeroizing::new(fs::read_to_string(path)?);
            let bytes = Zeroizing::new(
                BASE64
                    .decode(text.trim())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?,
            );
            Key::<XChaCha20Poly1305>::try_from(bytes.as_slice())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not a valid key"))
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Refuses a key that other users can read, as SSH does with private keys.
fn check_private(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "other users can read it (mode {:o}); run `chmod 600 {}`",
                mode & 0o777,
                path.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl SecretStore for FileStore {
    fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(self
            .read()?
            .get(environment)
            .and_then(|env| env.get(name))
            .cloned())
    }

    fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut values = self.read()?;
        values
            .entry(environment.to_owned())
            .or_default()
            .insert(name.to_owned(), value.to_owned());
        self.write(&values)
    }

    fn delete(&self, environment: &str, name: &str) -> Result<(), SecretError> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut values = self.read()?;
        let Some(env) = values.get_mut(environment) else {
            return Ok(());
        };
        if env.remove(name).is_none() {
            return Ok(());
        }
        if env.is_empty() {
            values.remove(environment);
        }
        self.write(&values)
    }

    fn describe(&self) -> String {
        format!("{LOCAL_DIR}/{SECRETS_FILE}")
    }
}

/// Secrets held in memory only.
#[derive(Debug, Default)]
pub struct MemoryStore {
    values: Mutex<HashMap<(String, String), String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError> {
        let values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(values
            .get(&(environment.to_owned(), name.to_owned()))
            .cloned())
    }

    fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError> {
        let mut values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        values.insert((environment.to_owned(), name.to_owned()), value.to_owned());
        Ok(())
    }

    fn delete(&self, environment: &str, name: &str) -> Result<(), SecretError> {
        let mut values = self
            .values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        values.remove(&(environment.to_owned(), name.to_owned()));
        Ok(())
    }

    fn describe(&self) -> String {
        "memory".to_owned()
    }
}

// ----- Environments and their secrets -----

/// A secret whose value couldn't be read.
#[derive(Debug)]
pub struct Unreadable {
    pub name: String,
    pub error: SecretError,
}

/// `environment` with each secret's value as kept on this machine, for
/// editing. A secret the store doesn't have keeps the value written in the
/// file, if any. Secrets that couldn't be read are listed, with an empty
/// value.
pub fn with_values(
    environment: &Environment,
    store: &dyn SecretStore,
) -> (Environment, Vec<Unreadable>) {
    let mut env = environment.clone();
    let mut unreadable = Vec::new();
    for var in env.variables.iter_mut().filter(|v| v.secret) {
        match store.get(&env.name, &var.name) {
            Ok(Some(value)) => var.value = value,
            Ok(None) => {}
            Err(error) => {
                var.value.clear();
                unreadable.push(Unreadable {
                    name: var.name.clone(),
                    error,
                });
            }
        }
    }
    (env, unreadable)
}

/// Stores the secret values of an edited environment: each secret whose
/// value differs from the store's is written (an empty one is removed), and
/// the secrets of `before` that are gone from `after`, or no longer secret,
/// are removed. Both are the same environment, by `after`'s name.
///
/// # Errors
///
/// Returns the first error from the store. Values handled before it stay
/// written.
pub fn save_values(
    store: &dyn SecretStore,
    before: &Environment,
    after: &Environment,
) -> Result<(), SecretError> {
    let env = after.name.as_str();
    for var in after.variables.iter().filter(|v| v.secret) {
        let current = store.get(env, &var.name)?;
        if var.value.is_empty() {
            if current.is_some() {
                store.delete(env, &var.name)?;
            }
        } else if current.as_deref() != Some(var.value.as_str()) {
            store.set(env, &var.name, &var.value)?;
        }
    }
    for var in before.variables.iter().filter(|v| v.secret) {
        let kept = after
            .variables
            .iter()
            .any(|v| v.secret && v.name == var.name);
        if !kept {
            store.delete(env, &var.name)?;
        }
    }
    Ok(())
}

/// Copies the values of the secrets named in `names` from one environment
/// to another, as when an environment is duplicated. Secrets without a
/// value are skipped.
///
/// # Errors
///
/// Returns the first error from the store.
pub fn copy_environment<'a>(
    store: &dyn SecretStore,
    from: &str,
    to: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<(), SecretError> {
    for name in names {
        if let Some(value) = store.get(from, name)? {
            store.set(to, name, &value)?;
        }
    }
    Ok(())
}

/// Moves the values of the secrets named in `names` to another
/// environment's name, as when an environment is renamed.
///
/// # Errors
///
/// Returns the first error from the store. Nothing is removed from the old
/// name unless every value was copied.
pub fn move_environment<'a>(
    store: &dyn SecretStore,
    from: &str,
    to: &str,
    names: impl IntoIterator<Item = &'a str> + Clone,
) -> Result<(), SecretError> {
    if from == to {
        return Ok(());
    }
    copy_environment(store, from, to, names.clone())?;
    delete_environment(store, from, names)
}

/// Removes the values of the secrets named in `names`, as when an
/// environment is deleted.
///
/// # Errors
///
/// Returns the first error from the store.
pub fn delete_environment<'a>(
    store: &dyn SecretStore,
    environment: &str,
    names: impl IntoIterator<Item = &'a str>,
) -> Result<(), SecretError> {
    for name in names {
        store.delete(environment, name)?;
    }
    Ok(())
}

/// Makes sure Git ignores everything in Butter's local folder, without
/// touching the collection's own `.gitignore`.
pub(crate) fn ensure_ignored(dir: &Path) -> io::Result<()> {
    let path = dir.join(".gitignore");
    if path.exists() {
        return Ok(());
    }
    fs::write(
        path,
        "# Butter's per-machine files. Never commit them.\n*\n",
    )
}

/// Writes a file only its owner can read, replacing it in one step.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{SECRETS_FILE}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}
