//! Protected environments: their secrets are encrypted with a password only
//! the user knows, so no program running as the user can read them, Butter's
//! own command line included.
//!
//! What is protected in a collection is kept in one file outside it, in the
//! user's data folder. Each environment there has its own salt, and a key
//! made from the password with Argon2id; its secrets are encrypted with
//! XChaCha20-Poly1305. The password and the key are never written.
//!
//! [`Protection::guard`] puts this in front of a [`SecretStore`]: secrets of
//! a protected environment come from the file once it is unlocked, and are
//! an error otherwise. [`crate::secrets::open`] always has it, with nothing
//! unlocked, so whatever reads secrets is refused unless it was handed a
//! [`Protection`] the user unlocked.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, Generate, Key, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::secrets::{self, SecretError, SecretStore};

const FORMAT: &str = "butter-protected";
const VERSION: u32 = 1;
/// Ties the encrypted data to this format, so it can't be passed off as
/// something else.
const AAD: &[u8] = b"butter-protected v1";
const FOLDER: &str = "protected";

/// What making a key from a password costs: 64 MiB and three passes, the
/// settings RFC 9106 recommends where memory is limited.
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 4;
/// The most a file may ask for, so a changed one can't use up the computer.
const MOST_MEMORY_KIB: u32 = 1024 * 1024;
const MOST_PASSES: u32 = 32;
const MOST_LANES: u32 = 16;

type Values = BTreeMap<String, String>;

/// Changes read the file and write it back: one at a time.
static CHANGING: Mutex<()> = Mutex::new(());

/// The protected environments of a collection, and the ones unlocked in this
/// process. Clones share what is unlocked.
#[derive(Clone)]
pub struct Protection {
    /// `None` when the user has no data folder: nothing can be protected.
    path: Option<PathBuf>,
    collection: String,
    /// By lowercase name.
    unlocked: Arc<Mutex<HashMap<String, Unlocked>>>,
}

#[derive(Clone)]
struct Unlocked {
    key: Zeroizing<Vec<u8>>,
    /// The salt the key was made with: a new password makes a new one, and
    /// this key is no use then.
    salt: String,
    until: Option<Until>,
}

/// When an environment locks again. Both clocks count: one stops while the
/// computer sleeps, the other can be set back.
#[derive(Clone, Copy)]
struct Until {
    instant: Instant,
    time: SystemTime,
}

impl Until {
    fn after(time: Duration) -> Self {
        Self {
            instant: Instant::now() + time,
            time: SystemTime::now() + time,
        }
    }

    fn left(self) -> Duration {
        let awake = self.instant.saturating_duration_since(Instant::now());
        let clock = self
            .time
            .duration_since(SystemTime::now())
            .unwrap_or_default();
        awake.min(clock)
    }
}

/// The file as stored on disk.
#[derive(Serialize, Deserialize)]
struct File {
    format: String,
    version: u32,
    /// The collection's folder, to tell the files apart.
    collection: String,
    environments: BTreeMap<String, Sealed>,
}

/// An environment's secrets, encrypted, and how its key is made.
#[derive(Clone, Serialize, Deserialize)]
struct Sealed {
    kdf: String,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    salt: String,
    nonce: String,
    data: String,
}

impl std::fmt::Debug for Protection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Protection")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Protection {
    /// The protection of the collection at `root`, with nothing unlocked.
    pub fn new(root: &Path) -> Self {
        Self::kept_in(root, secrets::data_dir().map(|dir| dir.join(FOLDER)))
    }

    /// As [`Self::new`], with the file kept in `folder`.
    pub fn in_folder(root: &Path, folder: &Path) -> Self {
        Self::kept_in(root, Some(folder.to_path_buf()))
    }

    fn kept_in(root: &Path, folder: Option<PathBuf>) -> Self {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let collection = root.to_string_lossy().into_owned();
        let path = folder.map(|folder| {
            let hash = Sha256::digest(collection.as_bytes());
            let mut name = String::new();
            for byte in hash.iter().take(16) {
                write!(name, "{byte:02x}").expect("writing to a string never fails");
            }
            folder.join(format!("{name}.json"))
        });
        Self {
            path,
            collection,
            unlocked: Arc::default(),
        }
    }

    /// The names of the protected environments.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read: which ones are
    /// protected isn't known then, so treat all of them as protected.
    pub fn names(&self) -> Result<Vec<String>, SecretError> {
        Ok(self.read()?.into_keys().collect())
    }

    /// Whether `environment` is protected.
    ///
    /// # Errors
    ///
    /// As [`Self::names`].
    pub fn is_protected(&self, environment: &str) -> Result<bool, SecretError> {
        Ok(find(&self.read()?, environment).is_some())
    }

    /// How long `environment` stays unlocked; `None` when it is locked.
    pub fn unlocked_for(&self, environment: &str) -> Option<Duration> {
        let mut unlocked = self.unlocked();
        let key = environment.to_lowercase();
        let left = unlocked.get(&key)?.until.map_or(Duration::MAX, Until::left);
        if left.is_zero() {
            unlocked.remove(&key);
            return None;
        }
        Some(left)
    }

    /// Protects `environment` with `password`: the values of the secrets
    /// `names` move from `stores` into the encrypted file, each from the
    /// first store that has it. They are removed from every store once the
    /// file is written and read back. It is locked afterwards.
    ///
    /// # Errors
    ///
    /// Returns an error when a store or the file can't be read or written.
    /// With [`SecretError::LeftBehind`] it is protected, and values are
    /// still in a store too.
    pub fn protect(
        &self,
        environment: &str,
        password: &str,
        names: &[String],
        stores: &[Box<dyn SecretStore>],
    ) -> Result<(), SecretError> {
        let _changing = changing();
        let mut environments = self.read()?;
        if find(&environments, environment).is_some() {
            return Err(SecretError::Locked {
                environment: environment.to_owned(),
            });
        }
        let mut values = Values::new();
        for name in names {
            for store in stores {
                if let Some(value) = store.get(environment, name)? {
                    values.insert(name.clone(), value);
                    break;
                }
            }
        }
        let sealed = Sealed::with_password(&values, password)?;
        environments.insert(environment.to_owned(), sealed);
        self.write(environments)?;
        // The stores' copies go only once these can be read again.
        let written = self.sealed(environment)?;
        let key = written.key(password)?;
        if written.open(&key).as_ref() != Some(&values) {
            return Err(self.damaged());
        }
        let mut left = None;
        for name in names {
            for store in stores {
                if let Err(err) = store.delete(environment, name) {
                    left.get_or_insert((store.describe(), err));
                }
            }
        }
        match left {
            None => Ok(()),
            Some((place, source)) => Err(SecretError::LeftBehind {
                environment: environment.to_owned(),
                place,
                reason: source.to_string(),
            }),
        }
    }

    /// Unlocks `environment` for `time`. Slow on purpose: call it off the UI
    /// thread.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::WrongPassword`], or an error when the file
    /// can't be read.
    pub fn unlock(
        &self,
        environment: &str,
        password: &str,
        time: Duration,
    ) -> Result<(), SecretError> {
        let sealed = self.sealed(environment)?;
        let key = sealed.key(password)?;
        if sealed.open(&key).is_none() {
            return Err(SecretError::WrongPassword);
        }
        self.unlocked().insert(
            environment.to_lowercase(),
            Unlocked {
                key,
                salt: sealed.salt,
                until: Some(Until::after(time)),
            },
        );
        Ok(())
    }

    /// Locks `environment` again.
    pub fn lock(&self, environment: &str) {
        self.unlocked().remove(&environment.to_lowercase());
    }

    /// Encrypts the secrets of `environment` with another password, and
    /// locks it.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::WrongPassword`] when `old` is wrong, or an
    /// error when the file can't be read or written.
    pub fn change_password(
        &self,
        environment: &str,
        old: &str,
        new: &str,
    ) -> Result<(), SecretError> {
        let _changing = changing();
        let values = self.values_with(environment, old)?;
        self.replace(environment, Sealed::with_password(&values, new)?)?;
        self.lock(environment);
        Ok(())
    }

    /// Stops protecting `environment`: its secrets go back to `store`.
    ///
    /// # Errors
    ///
    /// Returns [`SecretError::WrongPassword`], or an error when the store or
    /// the file can't be written; it stays protected then.
    pub fn unprotect(
        &self,
        environment: &str,
        password: &str,
        store: &dyn SecretStore,
    ) -> Result<(), SecretError> {
        let _changing = changing();
        for (name, value) in &self.values_with(environment, password)? {
            store.set(environment, name, value)?;
        }
        self.take(environment)?;
        self.lock(environment);
        Ok(())
    }

    /// Keeps `old` protected under the name `new`, as when an environment
    /// is renamed. It needn't be unlocked.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or written.
    pub fn rename(&self, old: &str, new: &str) -> Result<(), SecretError> {
        let _changing = changing();
        let mut environments = self.read()?;
        let Some(name) = find(&environments, old).map(|(name, _)| name.clone()) else {
            return Ok(());
        };
        if let Some(sealed) = environments.remove(&name) {
            environments.insert(new.to_owned(), sealed);
            self.write(environments)?;
        }
        let mut unlocked = self.unlocked();
        if let Some(open) = unlocked.remove(&old.to_lowercase()) {
            unlocked.insert(new.to_lowercase(), open);
        }
        Ok(())
    }

    /// Protects `to` with the password and secrets of `from`, as when an
    /// environment is duplicated. It needn't be unlocked.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or written.
    pub fn copy(&self, from: &str, to: &str) -> Result<(), SecretError> {
        let _changing = changing();
        self.replace(to, self.sealed(from)?)?;
        let mut unlocked = self.unlocked();
        if let Some(open) = unlocked.get(&from.to_lowercase()).cloned() {
            unlocked.insert(to.to_lowercase(), open);
        }
        Ok(())
    }

    /// Forgets `environment` and its secrets, as when it is deleted. It
    /// needn't be unlocked.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or written.
    pub fn forget(&self, environment: &str) -> Result<(), SecretError> {
        let _changing = changing();
        self.take(environment)?;
        self.lock(environment);
        Ok(())
    }

    /// What is unlocked now, staying so for as long as this is kept: for a
    /// send or a run, which finishes even when the time is up.
    #[must_use]
    pub fn for_a_run(&self) -> Self {
        let mut unlocked = self.unlocked().clone();
        unlocked.retain(|_, open| open.until.is_none_or(|until| !until.left().is_zero()));
        for open in unlocked.values_mut() {
            open.until = None;
        }
        Self {
            path: self.path.clone(),
            collection: self.collection.clone(),
            unlocked: Arc::new(Mutex::new(unlocked)),
        }
    }

    /// `store`, with the secrets of protected environments kept out of it:
    /// they come from here while unlocked, and are an error while locked.
    pub fn guard(&self, store: Box<dyn SecretStore>) -> Box<dyn SecretStore> {
        Box::new(Guard {
            protection: self.clone(),
            store,
        })
    }

    fn unlocked(&self) -> MutexGuard<'_, HashMap<String, Unlocked>> {
        self.unlocked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn values_with(&self, environment: &str, password: &str) -> Result<Values, SecretError> {
        let sealed = self.sealed(environment)?;
        let key = sealed.key(password)?;
        sealed.open(&key).ok_or(SecretError::WrongPassword)
    }

    /// The key and secrets of an unlocked environment.
    fn unlocked_values(
        &self,
        environment: &str,
        sealed: &Sealed,
    ) -> Result<(Zeroizing<Vec<u8>>, Values), SecretError> {
        let locked = || SecretError::Locked {
            environment: environment.to_owned(),
        };
        self.unlocked_for(environment).ok_or_else(locked)?;
        let open = self
            .unlocked()
            .get(&environment.to_lowercase())
            .cloned()
            .ok_or_else(locked)?;
        if open.salt != sealed.salt {
            // Its password was changed somewhere else.
            self.lock(environment);
            return Err(locked());
        }
        let values = sealed.open(&open.key).ok_or_else(|| self.damaged())?;
        Ok((open.key, values))
    }

    fn sealed(&self, environment: &str) -> Result<Sealed, SecretError> {
        find(&self.read()?, environment)
            .map(|(_, sealed)| sealed.clone())
            .ok_or_else(|| SecretError::NotProtected {
                environment: environment.to_owned(),
            })
    }

    fn replace(&self, environment: &str, sealed: Sealed) -> Result<(), SecretError> {
        let mut environments = self.read()?;
        let name = find(&environments, environment)
            .map_or_else(|| environment.to_owned(), |(name, _)| name.clone());
        environments.insert(name, sealed);
        self.write(environments)
    }

    fn take(&self, environment: &str) -> Result<(), SecretError> {
        let mut environments = self.read()?;
        let Some(name) = find(&environments, environment).map(|(name, _)| name.clone()) else {
            return Ok(());
        };
        environments.remove(&name);
        self.write(environments)
    }

    fn read(&self) -> Result<BTreeMap<String, Sealed>, SecretError> {
        let Some(path) = &self.path else {
            return Ok(BTreeMap::new());
        };
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(source) => {
                return Err(SecretError::Io {
                    path: path.clone(),
                    source,
                });
            }
        };
        let file: File = serde_json::from_str(&text).map_err(|source| SecretError::Format {
            path: path.clone(),
            source,
        })?;
        if file.format != FORMAT || file.version != VERSION {
            return Err(SecretError::Unsupported { path: path.clone() });
        }
        Ok(file.environments)
    }

    fn write(&self, environments: BTreeMap<String, Sealed>) -> Result<(), SecretError> {
        let Some(path) = &self.path else {
            return Err(SecretError::Key {
                path: PathBuf::from(FOLDER),
                reason: "neither XDG_DATA_HOME nor HOME is set, so there is no place for it".into(),
            });
        };
        let io_err = |source| SecretError::Io {
            path: path.clone(),
            source,
        };
        if environments.is_empty() {
            return match fs::remove_file(path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io_err(err)),
                _ => Ok(()),
            };
        }
        let file = File {
            format: FORMAT.to_owned(),
            version: VERSION,
            collection: self.collection.clone(),
            environments,
        };
        let mut text = serde_json::to_string_pretty(&file).expect("plain structs always serialize");
        text.push('\n');
        secrets::create_private_dir(path.parent().unwrap_or(Path::new("."))).map_err(io_err)?;
        secrets::write_private(path, text.as_bytes()).map_err(io_err)
    }

    fn damaged(&self) -> SecretError {
        SecretError::Decrypt {
            path: self.path.clone().unwrap_or_default(),
        }
    }
}

impl Sealed {
    /// `values` encrypted with a key made from `password` and a new salt.
    fn with_password(values: &Values, password: &str) -> Result<Self, SecretError> {
        // A nonce is 24 random bytes, more than the 16 a salt needs.
        let mut sealed = Self {
            kdf: "argon2id".to_owned(),
            memory_kib: MEMORY_KIB,
            passes: PASSES,
            lanes: LANES,
            salt: BASE64.encode(XNonce::generate()),
            nonce: String::new(),
            data: String::new(),
        };
        let key = sealed.key(password)?;
        sealed.seal(values, &key);
        Ok(sealed)
    }

    /// The key `password` makes, right or wrong.
    fn key(&self, password: &str) -> Result<Zeroizing<Vec<u8>>, SecretError> {
        let unusable = |reason: &str| SecretError::Key {
            path: PathBuf::from(FOLDER),
            reason: reason.to_owned(),
        };
        if self.kdf != "argon2id"
            || self.memory_kib > MOST_MEMORY_KIB
            || self.passes > MOST_PASSES
            || self.lanes > MOST_LANES
        {
            return Err(unusable(
                "it is made in a way this version of Butter doesn't know",
            ));
        }
        let salt = BASE64
            .decode(&self.salt)
            .map_err(|_| unusable("its salt is damaged"))?;
        let params = Params::new(self.memory_kib, self.passes, self.lanes, Some(32))
            .map_err(|err| unusable(&err.to_string()))?;
        let mut key = Zeroizing::new(vec![0; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &salt, &mut key)
            .map_err(|err| unusable(&err.to_string()))?;
        Ok(key)
    }

    fn seal(&mut self, values: &Values, key: &[u8]) {
        let plain =
            Zeroizing::new(serde_json::to_vec(values).expect("string maps always serialize"));
        let nonce = XNonce::generate();
        let data = cipher(key)
            .encrypt(
                &nonce,
                Payload {
                    msg: &plain,
                    aad: AAD,
                },
            )
            .expect("encrypting in memory never fails");
        self.nonce = BASE64.encode(nonce);
        self.data = BASE64.encode(data);
    }

    /// The secrets, or `None` when `key` is wrong or the file was changed.
    fn open(&self, key: &[u8]) -> Option<Values> {
        let nonce = BASE64.decode(&self.nonce).ok()?;
        let nonce = XNonce::try_from(nonce.as_slice()).ok()?;
        let data = BASE64.decode(&self.data).ok()?;
        let payload = Payload {
            msg: &data,
            aad: AAD,
        };
        let plain = Zeroizing::new(cipher(key).decrypt(&nonce, payload).ok()?);
        serde_json::from_slice(&plain).ok()
    }
}

fn cipher(key: &[u8]) -> XChaCha20Poly1305 {
    let key = Key::<XChaCha20Poly1305>::try_from(key).expect("keys are 32 bytes");
    XChaCha20Poly1305::new(&key)
}

fn changing() -> MutexGuard<'static, ()> {
    CHANGING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Environment names differ by more than letter case.
fn find<'a>(
    environments: &'a BTreeMap<String, Sealed>,
    name: &str,
) -> Option<(&'a String, &'a Sealed)> {
    environments
        .iter()
        .find(|(n, _)| n.to_lowercase() == name.to_lowercase())
}

/// See [`Protection::guard`].
struct Guard {
    protection: Protection,
    store: Box<dyn SecretStore>,
}

impl Guard {
    fn sealed(&self, environment: &str) -> Result<Option<Sealed>, SecretError> {
        Ok(find(&self.protection.read()?, environment).map(|(_, sealed)| sealed.clone()))
    }

    /// Changes the secrets of `environment`, when it is protected; `false`
    /// when it isn't.
    fn change(
        &self,
        environment: &str,
        change: impl FnOnce(&mut Values),
    ) -> Result<bool, SecretError> {
        let _changing = changing();
        let Some(mut sealed) = self.sealed(environment)? else {
            return Ok(false);
        };
        let (key, mut values) = self.protection.unlocked_values(environment, &sealed)?;
        change(&mut values);
        sealed.seal(&values, &key);
        self.protection.replace(environment, sealed)?;
        Ok(true)
    }
}

impl SecretStore for Guard {
    fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError> {
        let Some(sealed) = self.sealed(environment)? else {
            return self.store.get(environment, name);
        };
        let (_, mut values) = self.protection.unlocked_values(environment, &sealed)?;
        Ok(values.remove(name))
    }

    fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError> {
        let changed = self.change(environment, |values| {
            values.insert(name.to_owned(), value.to_owned());
        })?;
        if changed {
            return Ok(());
        }
        self.store.set(environment, name, value)
    }

    fn delete(&self, environment: &str, name: &str) -> Result<(), SecretError> {
        let changed = self.change(environment, |values| {
            values.remove(name);
        })?;
        if changed {
            return Ok(());
        }
        self.store.delete(environment, name)
    }

    fn describe(&self) -> String {
        self.store.describe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;

    const HOUR: Duration = Duration::from_secs(3600);

    struct Fixture {
        dir: tempfile::TempDir,
        protection: Protection,
        store: Arc<MemoryStore>,
    }

    /// Production protected with the password `butter`, its token `t0ken`,
    /// and Local as it is.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MemoryStore::new());
        store.set("Production", "token", "t0ken").unwrap();
        store.set("Local", "token", "local").unwrap();
        let protection = Protection::in_folder(dir.path(), &dir.path().join("data"));
        let fixture = Fixture {
            dir,
            protection,
            store,
        };
        fixture
            .protection
            .protect(
                "Production",
                "butter",
                &["token".to_owned(), "unset".to_owned()],
                &[Box::new(fixture.store.clone())],
            )
            .unwrap();
        fixture
    }

    impl Fixture {
        fn guard(&self) -> Box<dyn SecretStore> {
            self.protection.guard(Box::new(self.store.clone()))
        }

        fn token(&self) -> Result<Option<String>, SecretError> {
            self.guard().get("Production", "token")
        }

        fn file(&self) -> PathBuf {
            self.protection.path.clone().unwrap()
        }
    }

    #[test]
    fn protecting_moves_the_secrets_out_of_the_store() {
        let f = fixture();
        assert_eq!(f.store.get("Production", "token").unwrap(), None);
        assert!(matches!(f.token(), Err(SecretError::Locked { .. })));
        assert!(!fs::read_to_string(f.file()).unwrap().contains("t0ken"));
        assert_eq!(f.protection.names().unwrap(), ["Production"]);
        // Any letter case is the same environment.
        assert!(f.protection.is_protected("production").unwrap());
        assert!(f.guard().get("PRODUCTION", "token").is_err());
        // The others are left alone.
        assert_eq!(
            f.guard().get("Local", "token").unwrap().as_deref(),
            Some("local")
        );
    }

    #[test]
    fn only_the_password_unlocks_and_only_here() {
        let f = fixture();
        assert!(matches!(
            f.protection.unlock("Production", "margarine", HOUR),
            Err(SecretError::WrongPassword)
        ));
        assert!(f.token().is_err());
        f.protection.unlock("production", "butter", HOUR).unwrap();
        assert_eq!(f.token().unwrap().as_deref(), Some("t0ken"));
        assert_eq!(f.guard().get("Production", "unset").unwrap(), None);

        // Another process, such as the command line, has nothing unlocked.
        let other = Protection::in_folder(f.dir.path(), &f.dir.path().join("data"));
        let other = other.guard(Box::new(f.store.clone()));
        assert!(matches!(
            other.get("Production", "token"),
            Err(SecretError::Locked { .. })
        ));

        f.protection.lock("Production");
        assert!(f.token().is_err());
    }

    #[test]
    fn it_locks_again_when_the_time_is_up_but_a_run_goes_on() {
        let f = fixture();
        f.protection.unlock("Production", "butter", HOUR).unwrap();
        let run = f.protection.for_a_run().guard(Box::new(f.store.clone()));
        assert!(f.protection.unlocked_for("Production").unwrap() <= HOUR);
        f.protection.unlocked().get_mut("production").unwrap().until =
            Some(Until::after(Duration::ZERO));
        assert_eq!(f.protection.unlocked_for("Production"), None);
        assert!(f.token().is_err());
        assert_eq!(
            run.get("Production", "token").unwrap().as_deref(),
            Some("t0ken")
        );
        // One that starts now has nothing.
        let late = f.protection.for_a_run().guard(Box::new(f.store.clone()));
        assert!(late.get("Production", "token").is_err());
    }

    #[test]
    fn secrets_change_only_while_unlocked() {
        let f = fixture();
        assert!(f.guard().set("Production", "token", "new").is_err());
        assert!(f.guard().delete("Production", "token").is_err());
        f.protection.unlock("Production", "butter", HOUR).unwrap();
        f.guard().set("Production", "token", "new").unwrap();
        assert_eq!(f.token().unwrap().as_deref(), Some("new"));
        assert_eq!(f.store.get("Production", "token").unwrap(), None);
        f.guard().delete("Production", "token").unwrap();
        assert_eq!(f.token().unwrap(), None);
    }

    #[test]
    fn the_password_changes_and_old_keys_stop_working() {
        let f = fixture();
        f.protection.unlock("Production", "butter", HOUR).unwrap();
        let run = f.protection.for_a_run();
        assert!(matches!(
            f.protection.change_password("Production", "wrong", "x"),
            Err(SecretError::WrongPassword)
        ));
        f.protection
            .change_password("Production", "butter", "ghee")
            .unwrap();
        assert!(f.token().is_err());
        let run = run.guard(Box::new(f.store.clone()));
        assert!(matches!(
            run.get("Production", "token"),
            Err(SecretError::Locked { .. })
        ));
        assert!(f.protection.unlock("Production", "butter", HOUR).is_err());
        f.protection.unlock("Production", "ghee", HOUR).unwrap();
        assert_eq!(f.token().unwrap().as_deref(), Some("t0ken"));
    }

    #[test]
    fn removing_the_protection_needs_the_password_and_gives_the_secrets_back() {
        let f = fixture();
        assert!(
            f.protection
                .unprotect("Production", "no", &f.store)
                .is_err()
        );
        assert!(f.protection.is_protected("Production").unwrap());
        f.protection
            .unprotect("Production", "butter", &f.store)
            .unwrap();
        assert_eq!(f.token().unwrap().as_deref(), Some("t0ken"));
        assert!(!f.file().exists());
    }

    #[test]
    fn a_renamed_environment_stays_protected_and_a_deleted_one_is_forgotten() {
        let f = fixture();
        f.protection.rename("Production", "Live").unwrap();
        assert!(!f.protection.is_protected("Production").unwrap());
        f.protection.unlock("Live", "butter", HOUR).unwrap();
        assert_eq!(
            f.guard().get("Live", "token").unwrap().as_deref(),
            Some("t0ken")
        );
        f.protection.copy("Live", "Live copy").unwrap();
        assert_eq!(f.protection.names().unwrap(), ["Live", "Live copy"]);
        assert_eq!(
            f.guard().get("Live copy", "token").unwrap().as_deref(),
            Some("t0ken")
        );
        f.protection.forget("Live copy").unwrap();
        f.protection.forget("Live").unwrap();
        assert_eq!(f.protection.names().unwrap(), [""; 0]);
        assert_eq!(f.guard().get("Live", "token").unwrap(), None);
    }

    #[test]
    fn a_file_that_cant_be_read_gives_no_secrets_at_all() {
        let f = fixture();
        fs::write(f.file(), "{ not json").unwrap();
        assert!(f.protection.is_protected("Local").is_err());
        assert!(f.guard().get("Local", "token").is_err());
        assert!(f.guard().set("Local", "token", "x").is_err());
        assert_eq!(fs::read_to_string(f.file()).unwrap(), "{ not json");
    }

    #[test]
    fn a_changed_file_cant_ask_for_endless_memory() {
        let f = fixture();
        let text = fs::read_to_string(f.file()).unwrap();
        let text = text.replace("\"memory_kib\": 65536", "\"memory_kib\": 4000000000");
        fs::write(f.file(), text).unwrap();
        assert!(matches!(
            f.protection.unlock("Production", "butter", HOUR),
            Err(SecretError::Key { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let f = fixture();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&f.file()), 0o600);
        assert_eq!(mode(f.file().parent().unwrap()), 0o700);
    }

    /// Refuses to delete.
    struct Stuck(MemoryStore);

    impl SecretStore for Stuck {
        fn get(&self, environment: &str, name: &str) -> Result<Option<String>, SecretError> {
            self.0.get(environment, name)
        }
        fn set(&self, environment: &str, name: &str, value: &str) -> Result<(), SecretError> {
            self.0.set(environment, name, value)
        }
        fn delete(&self, _: &str, _: &str) -> Result<(), SecretError> {
            Err(SecretError::WrongPassword)
        }
        fn describe(&self) -> String {
            "a stuck store".to_owned()
        }
    }

    #[test]
    fn a_value_left_in_a_store_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let protection = Protection::in_folder(dir.path(), dir.path());
        let store = Stuck(MemoryStore::new());
        store.set("Production", "token", "t0ken").unwrap();
        let result = protection.protect(
            "Production",
            "butter",
            &["token".to_owned()],
            &[Box::new(store)],
        );
        assert!(matches!(result, Err(SecretError::LeftBehind { .. })));
        assert!(protection.is_protected("Production").unwrap());
    }
}
