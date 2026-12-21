//! Questions Git asks while it works, such as an HTTPS password, answered
//! in Butter's window rather than in a terminal there isn't.
//!
//! Git runs the program in `GIT_ASKPASS` with the question and reads the
//! answer from its output. Butter names itself there: run that way, it
//! passes the question to the Butter that started Git, over a socket only
//! this user can open, with a token only that Butter knows, and prints the
//! answer. Answers are never stored. SSH passphrases are left to the
//! system's agent.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the helper finds the asking Butter.
const SOCKET_VAR: &str = "BUTTER_ASKPASS_SOCKET";
const TOKEN_VAR: &str = "BUTTER_ASKPASS_TOKEN";

/// When this process was started by Git to ask a question, asks it and
/// returns the exit code to end with. Call it first thing in `main`.
pub fn helper_main() -> Option<i32> {
    let socket = std::env::var_os(SOCKET_VAR)?;
    let token = std::env::var(TOKEN_VAR).ok()?;
    let question = std::env::args().nth(1).unwrap_or_default();
    match ask(Path::new(&socket), &token, &question) {
        Ok(Some(answer)) => {
            println!("{answer}");
            Some(0)
        }
        Ok(None) => Some(1),
        Err(err) => {
            eprintln!("butter: can't ask for an answer: {err}");
            Some(1)
        }
    }
}

#[cfg(unix)]
pub use unix::{Server, ask};

#[cfg(not(unix))]
pub use other::{Server, ask};

/// The variables that make Git ask its questions through `server`, with
/// `helper` the program Git runs to ask.
fn env_for(helper: &Path, socket: &Path, token: &str) -> Vec<(OsString, OsString)> {
    vec![
        ("GIT_ASKPASS".into(), helper.into()),
        (SOCKET_VAR.into(), socket.into()),
        (TOKEN_VAR.into(), token.into()),
    ]
}

/// A fresh secret, from the system's random source.
fn token() -> std::io::Result<String> {
    use std::io::Read as _;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().fold(String::new(), |mut hex, b| {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
        hex
    }))
}

/// Where the socket goes: the user's runtime folder, which only they can
/// open, or a folder of its own made so.
fn socket_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("butter-{}", std::process::id()))
}

#[cfg(unix)]
mod unix {
    use std::io::{self, BufRead as _, BufReader, Write as _};
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// Counts servers, so each has its own socket.
    static NEXT: AtomicU32 = AtomicU32::new(0);

    type Asker = dyn Fn(&str) -> Option<String> + Send + Sync;

    /// Answers the helper's questions while it lives.
    pub struct Server {
        socket: PathBuf,
        token: String,
        closed: Arc<AtomicBool>,
    }

    impl Server {
        /// Starts listening; `ask` is called on a thread of its own for
        /// each question, and returns the answer, or `None` when the person
        /// declined.
        ///
        /// # Errors
        ///
        /// Returns an error when the socket can't be made.
        pub fn start(
            ask: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
        ) -> io::Result<Self> {
            let dir = super::socket_dir();
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
            let socket = dir.join(format!(
                "askpass-{}.sock",
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_file(&socket);
            let listener = UnixListener::bind(&socket)?;
            let token = super::token()?;
            let closed = Arc::new(AtomicBool::new(false));
            let ask: Arc<Asker> = Arc::new(ask);
            {
                let token = token.clone();
                let closed = Arc::clone(&closed);
                std::thread::Builder::new()
                    .name("git askpass".into())
                    .spawn(move || {
                        for stream in listener.incoming() {
                            if closed.load(Ordering::Relaxed) {
                                break;
                            }
                            let Ok(stream) = stream else { continue };
                            let ask = Arc::clone(&ask);
                            let token = token.clone();
                            // A question that can't be answered leaves the
                            // helper without an answer, and Git says so.
                            std::thread::spawn(move || answer(stream, &token, &*ask));
                        }
                    })?;
            }
            Ok(Self {
                socket,
                token,
                closed,
            })
        }

        /// The variables to give a `git` command, with `helper` the program
        /// Git runs to ask: this one.
        pub fn env(&self, helper: &Path) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
            super::env_for(helper, &self.socket, &self.token)
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.closed.store(true, Ordering::Relaxed);
            // Wakes the listening thread so it sees it should stop.
            let _ = UnixStream::connect(&self.socket);
            let _ = std::fs::remove_file(&self.socket);
            if let Some(dir) = self.socket.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }

    /// One question: the token, then the question, each on a line; the
    /// answer is `+` and the text, or `-` when declined.
    fn answer(stream: UnixStream, token: &str, ask: &Asker) -> io::Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut sent = String::new();
        reader.read_line(&mut sent)?;
        if sent.trim_end_matches('\n') != token {
            return Err(io::Error::other("a question came without the right token"));
        }
        let mut question = String::new();
        reader.read_line(&mut question)?;
        let reply = match ask(question.trim_end_matches('\n')) {
            Some(answer) => format!("+{answer}\n"),
            None => "-\n".to_owned(),
        };
        let mut stream = stream;
        stream.write_all(reply.as_bytes())
    }

    /// Asks the Butter listening at `socket`: what the helper does.
    ///
    /// # Errors
    ///
    /// Returns an error when Butter can't be reached.
    pub fn ask(socket: &Path, token: &str, question: &str) -> io::Result<Option<String>> {
        let mut stream = UnixStream::connect(socket)?;
        let question = question.replace(['\n', '\r'], " ");
        stream.write_all(format!("{token}\n{question}\n").as_bytes())?;
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply)?;
        let reply = reply.trim_end_matches('\n');
        Ok(reply.strip_prefix('+').map(str::to_owned))
    }
}

#[cfg(not(unix))]
mod other {
    use std::io;
    use std::path::Path;

    /// Questions can't be passed on here: Git asks in its own way.
    pub struct Server;

    impl Server {
        /// # Errors
        ///
        /// Always: there is no way to listen here yet.
        pub fn start(
            _: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
        ) -> io::Result<Self> {
            Err(io::Error::other("not supported on this system"))
        }

        pub fn env(&self, _: &Path) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
            Vec::new()
        }
    }

    /// # Errors
    ///
    /// Always: there is no way to ask here yet.
    pub fn ask(_: &Path, _: &str, _: &str) -> io::Result<Option<String>> {
        Err(io::Error::other("not supported on this system"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn socket_and_token(server: &Server) -> (PathBuf, String) {
        let env = server.env(Path::new("/bin/helper"));
        let get = |name: &str| {
            env.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        assert_eq!(get("GIT_ASKPASS"), "/bin/helper");
        (
            PathBuf::from(get(SOCKET_VAR)),
            get(TOKEN_VAR).into_string().unwrap(),
        )
    }

    #[test]
    fn questions_reach_the_server_and_answers_come_back() {
        let server = Server::start(|question| {
            question
                .starts_with("Password for")
                .then(|| "hunter2".to_owned())
        })
        .unwrap();
        let (socket, token) = socket_and_token(&server);
        assert_eq!(
            ask(&socket, &token, "Password for 'https://ada@example.test': ").unwrap(),
            Some("hunter2".to_owned())
        );
        // Declined.
        assert_eq!(
            ask(&socket, &token, "Username for 'https://example.test': ").unwrap(),
            None
        );
        // Without the token, nothing is asked or answered.
        assert_eq!(ask(&socket, "wrong", "Password for x").unwrap(), None);
        drop(server);
        assert!(!socket.exists());
    }
}
