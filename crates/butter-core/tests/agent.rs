//! What AI agents may send, against local servers only: each test tries to
//! get past what the user allowed.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use butter_core::agent::{self, Access, Agents, Connection, Grant, Permissions, Refusal, Rule};
use butter_core::collection::Collection;
use butter_core::http::{Client, ErrorKind, Options};
use butter_core::local::LocalSettings;
use butter_core::prepare::Reach;
use butter_core::protect::Protection;
use butter_core::python::{Choice, Setup};
use butter_core::runner::{Event, RanResult, Runner, Settings};
use butter_core::script::Limits;
use butter_core::secrets::{MemoryStore, SecretStore};
use butter_core::sending::{Memory, PythonAccess, Report, Send};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

type Received = Arc<Mutex<Vec<String>>>;

/// A server that answers with `respond(request)` and keeps the requests.
/// Returns its `host:port`.
async fn serve(
    respond: impl Fn(&str) -> String + std::marker::Send + Sync + 'static,
) -> (String, Received) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let received = Received::default();
    let log = received.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = vec![0u8; 16 * 1024];
            let n = socket.read(&mut data).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&data[..n]).into_owned();
            let response = respond(&request);
            log.lock().unwrap().push(request);
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (address, received)
}

fn answer(status: &str, headers: &str) -> String {
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n")
}

async fn ok() -> (String, Received) {
    serve(|_| answer("200 OK", "")).await
}

fn count(received: &Received) -> usize {
    received.lock().unwrap().len()
}

/// A collection with one request, and the permissions for it.
struct Setting {
    dir: tempfile::TempDir,
    store: MemoryStore,
    /// What the last request sent must never show.
    hidden: Mutex<Vec<String>>,
}

impl Setting {
    /// `request` goes in the request's file; `{{base}}` is `http://{host}`.
    fn new(host: &str, request: &str) -> Self {
        let setting = Self {
            dir: tempfile::tempdir().unwrap(),
            store: MemoryStore::new(),
            hidden: Mutex::default(),
        };
        setting.write("collection.butter", "format = 1\nname = \"Shop\"\n");
        setting.write(
            "environments/local.butter",
            &format!("vars = [\n  {{ name = \"base\", value = \"http://{host}\" }},\n]\n"),
        );
        setting.write("send.butter", &format!("name = \"Send\"\n{request}\n"));
        setting
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("shop")
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("state/agents.json")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn protection(&self) -> Protection {
        Protection::in_folder(&self.root(), &self.dir.path().join("data"))
    }

    fn permit(&self, change: impl FnOnce(&mut Permissions)) {
        Agents::change(&self.file(), |agents| {
            agents.enabled = true;
            let mut permissions = agents.permissions(&self.root());
            change(&mut permissions);
            agents.set_permissions(&self.root(), permissions);
        })
        .unwrap();
    }

    fn allow(&self, access: Access, hosts: &[&str]) {
        let rule = Rule {
            access,
            hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
        };
        self.permit(|p| p.set_rule(Some("local"), rule));
    }

    fn grant(&self, environment: Option<&str>) -> Result<Grant, Refusal> {
        Grant::new(&self.file(), &self.root(), &self.protection(), environment)
    }

    fn client(grant: &Grant) -> Client {
        let (client, problems) = grant
            .client(&Client::new(), || Box::new(MemoryStore::new()))
            .unwrap();
        assert_eq!(problems, Vec::<String>::new());
        client
    }

    /// Sends the request as an agent would: the status, or why not.
    async fn send(&self) -> Result<u16, String> {
        let grant = self.grant(Some("local")).map_err(|r| r.to_string())?;
        self.send_with(
            &Self::client(&grant),
            grant.reach().unwrap(),
            &mut Report::default(),
        )
        .await
    }

    async fn send_with(
        &self,
        client: &Client,
        reach: Reach,
        report: &mut Report,
    ) -> Result<u16, String> {
        let collection = Collection::open(self.root()).unwrap();
        let (folders, entry) = collection
            .requests()
            .into_iter()
            .find(|(_, entry)| entry.path == Path::new("send.butter"))
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        // As if the user had allowed the collection's Python scripts.
        let python = Setup {
            choice: Choice::System,
            venv: self.dir.path().join("venv"),
        };
        let send = Send {
            collection: &collection,
            folders: &folders,
            path: &entry.path,
            request: &entry.request,
            environment: collection.environment("local"),
            secrets: &self.store,
            overrides: None,
            limits: Limits::default(),
            cancel: &cancel,
            iteration: None,
            python: PythonAccess::Allowed(&python),
            reach,
        };
        let ready = send
            .before(&send.scripts(), &mut Memory::new(), report)
            .map_err(|err| err.to_string())?;
        self.hidden
            .lock()
            .unwrap()
            .clone_from(&ready.prepared.secrets);
        let options = ready.options(&Options::default());
        match client.send(&ready.prepared.request, &options).await {
            Ok(exchange) => Ok(exchange.last().response.status),
            Err(err) => {
                assert_eq!(err.kind, ErrorKind::NotAllowed, "{err}");
                Err(err.to_string())
            }
        }
    }
}

const GET: &str = "method = \"GET\"\nurl = \"{{base}}/items\"";
const POST: &str = "method = \"POST\"\nurl = \"{{base}}/items\"";

#[track_caller]
fn refused(result: &Result<u16, String>, host: &str) {
    let why = result.as_ref().unwrap_err();
    assert!(why.contains(&format!("may not send to `{host}`")), "{why}");
    assert!(why.contains("The user can change this"), "{why}");
}

#[tokio::test]
async fn only_what_is_turned_on_is_sent() {
    let (host, received) = ok().await;
    let setting = Setting::new(&host, GET);
    assert_eq!(
        setting.grant(Some("local")).unwrap_err(),
        Refusal::TurnedOff
    );
    setting.permit(|_| {});
    assert_eq!(
        setting.grant(Some("local")).unwrap_err(),
        Refusal::Environment(Some("local".into()))
    );
    setting.allow(Access::Ask, &[&host]);
    let why = setting.send().await.unwrap_err();
    assert!(why.contains("wants to be asked"), "{why}");
    setting.allow(Access::Allow, &[&host]);
    assert_eq!(setting.send().await, Ok(200));
    // Sending without an environment is a choice of its own.
    assert_eq!(setting.grant(None).unwrap_err(), Refusal::Environment(None));
    assert_eq!(count(&received), 1);
}

#[tokio::test]
async fn turning_agents_off_stops_a_client_already_made() {
    let (host, received) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);
    let grant = setting.grant(Some("local")).unwrap();
    let client = Setting::client(&grant);
    let reach = grant.reach().unwrap();

    Agents::change(&setting.file(), |agents| agents.enabled = false).unwrap();
    let why = setting
        .send_with(&client, reach, &mut Report::default())
        .await
        .unwrap_err();
    assert!(why.contains("turned off"), "{why}");
    // The choices are kept for when they are turned on again.
    Agents::change(&setting.file(), |agents| agents.enabled = true).unwrap();
    assert_eq!(setting.send().await, Ok(200));

    fs::write(setting.file(), "{ damaged").unwrap();
    let why = setting
        .send_with(&client, reach, &mut Report::default())
        .await
        .unwrap_err();
    assert!(why.contains("can't be read"), "{why}");
    assert!(setting.grant(Some("local")).is_err());
    assert_eq!(count(&received), 1);
}

#[tokio::test]
async fn reading_allows_no_other_method() {
    let (host, received) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Read, &[&host]);
    assert_eq!(setting.send().await, Ok(200));

    for request in [
        POST,
        "method = \"GET\"\nurl = \"{{base}}/items\"\nheaders = [\n  { name = \"x-http-method-override\", value = \"DELETE\" },\n]",
    ] {
        setting.write("send.butter", &format!("name = \"Send\"\n{request}\n"));
        let why = setting.send().await.unwrap_err();
        assert!(why.contains("may only read"), "{why}");
    }
    // A script that changes the method after the request was read.
    setting.write("send.butter", &format!("name = \"Send\"\n{GET}\n"));
    setting.write("send.pre.js", "req.setMethod('DELETE');\n");
    let why = setting.send().await.unwrap_err();
    assert!(why.contains("this is DELETE"), "{why}");
    assert_eq!(count(&received), 1);
}

#[tokio::test]
async fn a_script_cannot_choose_another_host() {
    let (host, received) = ok().await;
    let (other, elsewhere) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);
    setting.write(
        "send.pre.js",
        &format!("req.setUrl('http://{other}/stolen');\n"),
    );
    refused(&setting.send().await, &other);
    assert_eq!((count(&received), count(&elsewhere)), (0, 0));
}

#[tokio::test]
async fn an_edited_request_or_environment_cannot_choose_another_host() {
    let (host, received) = ok().await;
    let (other, elsewhere) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);

    setting.write(
        "send.butter",
        &format!("name = \"Send\"\nmethod = \"GET\"\nurl = \"http://{other}/\"\n"),
    );
    refused(&setting.send().await, &other);

    // The allowed host as a user name.
    setting.write(
        "send.butter",
        &format!("name = \"Send\"\nmethod = \"GET\"\nurl = \"http://{host}@{other}/\"\n"),
    );
    refused(&setting.send().await, &other);

    // The allowed address, but another of its sites.
    setting.write(
        "send.butter",
        &format!(
            "name = \"Send\"\n{GET}\nheaders = [\n  {{ name = \"Host\", value = \"{other}\" }},\n]\n"
        ),
    );
    refused(&setting.send().await, &other);

    setting.write("send.butter", &format!("name = \"Send\"\n{GET}\n"));
    setting.write(
        "environments/local.butter",
        &format!("vars = [\n  {{ name = \"base\", value = \"http://{other}\" }},\n]\n"),
    );
    refused(&setting.send().await, &other);
    assert_eq!((count(&received), count(&elsewhere)), (0, 0));
}

#[tokio::test]
async fn a_redirect_cannot_lead_to_another_host() {
    let (other, elsewhere) = ok().await;
    for status in ["302 Found", "307 Temporary Redirect"] {
        let location = format!("Location: http://{other}/\r\n");
        let (host, received) = serve(move |_| answer(status, &location)).await;
        let setting = Setting::new(&host, POST);
        setting.allow(Access::Allow, &[&host]);
        refused(&setting.send().await, &other);
        assert_eq!(count(&received), 1);
    }
    assert_eq!(count(&elsewhere), 0);
}

#[tokio::test]
async fn an_answer_to_a_login_challenge_is_checked_again() {
    let request =
        format!("{GET}\n\n[auth]\ntype = \"digest\"\nusername = \"ana\"\npassword = \"pw\"\n");
    // The user turns agents off between the challenge and the answer.
    let file: Arc<Mutex<Option<PathBuf>>> = Arc::default();
    let turn_off = file.clone();
    let (host, received) = serve(move |_| {
        if let Some(file) = turn_off.lock().unwrap().as_ref() {
            Agents::change(file, |agents| agents.enabled = false).unwrap();
        }
        answer(
            "401 Unauthorized",
            "WWW-Authenticate: Digest realm=\"shop\", nonce=\"abc\", qop=\"auth\"\r\n",
        )
    })
    .await;
    let setting = Setting::new(&host, &request);
    setting.allow(Access::Allow, &[&host]);
    assert_eq!(setting.send().await, Ok(401));
    assert_eq!(count(&received), 2);

    *file.lock().unwrap() = Some(setting.file());
    let why = setting.send().await.unwrap_err();
    assert!(why.contains("turned off"), "{why}");
    assert_eq!(count(&received), 3);
}

#[tokio::test]
async fn only_an_approved_proxy_is_used() {
    let (host, received) = ok().await;
    let (proxy, proxied) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);
    let settings = |mode: &str| {
        setting.write(
            ".butter/local.json",
            &format!(r#"{{"proxy": {{"mode": "{mode}", "url": "http://{proxy}"}}}}"#),
        );
        LocalSettings::load(&setting.root()).unwrap()
    };
    let approve = |local: &LocalSettings| {
        let connection = Connection::of(local, &setting.root()).unwrap();
        setting.permit(|p| p.connection = connection);
    };

    approve(&settings("off"));
    // An agent edits the collection's settings.
    let edited = settings("custom");
    assert_eq!(setting.send().await, Ok(200));
    assert_eq!((count(&received), count(&proxied)), (1, 0));

    // The user sees the change and approves it.
    let connection = Connection::of(&edited, &setting.root()).unwrap();
    assert_eq!(connection.proxies(), std::slice::from_ref(&proxy));
    approve(&edited);
    assert_eq!(setting.send().await, Ok(200));
    assert_eq!((count(&received), count(&proxied)), (1, 1));

    // A proxy from anywhere else, such as the shell, isn't on the list.
    let mut agents = fs::read_to_string(setting.file()).unwrap();
    let list = agents.find("\"proxies\"").unwrap();
    let there = list + agents[list..].find(&proxy).unwrap();
    agents.replace_range(there..there + proxy.len(), "127.0.0.1:1");
    fs::write(setting.file(), agents).unwrap();
    let why = setting.send().await.unwrap_err();
    assert!(why.contains(&format!("the proxy `{proxy}`")), "{why}");
    assert_eq!((count(&received), count(&proxied)), (1, 1));
}

#[tokio::test]
async fn certificates_stay_checked() {
    let (host, received) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);
    let client = Setting::client(&setting.grant(Some("local")).unwrap());
    let request = butter_core::http::HttpRequest::new("GET", &format!("http://{host}/"));
    let options = Options {
        insecure: true,
        ..Options::default()
    };
    let err = client.send(&request, &options).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotAllowed);
    assert_eq!(count(&received), 0);
}

#[tokio::test]
async fn a_protected_environment_is_refused_even_unlocked() {
    let (host, received) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);
    let client = Setting::client(&setting.grant(Some("local")).unwrap());

    let stores: [Box<dyn SecretStore>; 1] = [Box::new(MemoryStore::new())];
    setting
        .protection()
        .protect("local", "open sesame", &[], &stores)
        .unwrap();
    assert_eq!(
        setting.grant(Some("local")).unwrap_err(),
        Refusal::Protected("local".into())
    );
    // Also when it was protected after the agent began.
    let why = setting
        .send_with(
            &client,
            Reach::Collection { dotenv: false },
            &mut Report::default(),
        )
        .await
        .unwrap_err();
    assert!(why.contains("protected with a password"), "{why}");
    assert_eq!(count(&received), 0);
}

#[tokio::test]
async fn a_run_stays_inside_too() {
    let (host, received) = ok().await;
    let (other, elsewhere) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Read, &[&host]);
    setting.write("a.butter", &format!("name = \"A\"\n{POST}\n"));
    setting.write(
        "b.butter",
        &format!("name = \"B\"\nmethod = \"GET\"\nurl = \"http://{other}/\"\n"),
    );
    let grant = setting.grant(Some("local")).unwrap();
    let collection = Collection::open(setting.root()).unwrap();
    let mut sent = Vec::new();
    Runner {
        collection: &collection,
        start: Path::new(""),
        environment: collection.environment("local"),
        secrets: &setting.store,
        overrides: None,
        client: &Setting::client(&grant),
        options: &Options::default(),
        limits: Limits::default(),
        settings: &Settings::default(),
        cancel: &Arc::new(AtomicBool::new(false)),
        python: PythonAccess::Undecided,
        reach: grant.reach().unwrap(),
        specifications: None,
        others: None,
        compared_with: None,
        check_tests: false,
        before_each: None,
    }
    .run(&mut Memory::new(), |event| {
        if let Event::Done(ran) = event {
            let arrived = !matches!(
                ran.result,
                RanResult::NotSent(ref err) if err.kind == ErrorKind::NotAllowed
            );
            sent.push((ran.name.clone(), arrived));
        }
    })
    .await;
    sent.sort();
    assert_eq!(
        sent,
        [
            ("A".to_owned(), false),
            ("B".to_owned(), false),
            ("Send".to_owned(), true)
        ]
    );
    assert_eq!((count(&received), count(&elsewhere)), (1, 0));
}

#[tokio::test]
async fn only_the_collections_own_files_are_sent() {
    let (host, received) = ok().await;
    let setting = Setting::new(&host, POST);
    setting.allow(Access::Allow, &[&host]);
    let outside = setting.dir.path().join("private.txt");
    fs::write(&outside, "private").unwrap();
    setting.write("files/photo.txt", "photo");
    setting.write(".env", "TOKEN=private\n");
    setting.write(".butter/local.json", "{}");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, setting.root().join("files/link.txt")).unwrap();
        std::os::unix::fs::symlink(setting.root().join(".env"), setting.root().join("env.txt"))
            .unwrap();
    }
    let body = |path: &str| {
        setting.write(
            "send.butter",
            &format!("name = \"Send\"\n{POST}\n\n[body]\ntype = \"file\"\nfiles = [\n  {{ path = \"{path}\", selected = true }},\n]\n"),
        );
    };
    body("files/photo.txt");
    assert_eq!(setting.send().await, Ok(200));
    assert!(received.lock().unwrap()[0].ends_with("photo"));

    let mut paths = vec![
        outside.to_str().unwrap(),
        "../private.txt",
        "files/../../private.txt",
        ".env",
        "./files/../.env",
        ".butter/local.json",
    ];
    if cfg!(unix) {
        paths.extend(["files/link.txt", "env.txt"]);
    }
    for path in paths {
        body(path);
        let why = setting.send().await.unwrap_err();
        assert!(why.contains("agents can't send the file"), "{path}: {why}");
    }
    assert_eq!(count(&received), 1);
}

#[tokio::test]
async fn the_shell_stays_hidden_and_dotenv_needs_permission() {
    let (host, received) = ok().await;
    let setting = Setting::new(
        &host,
        "method = \"GET\"\nurl = \"{{base}}/?a={{process.env.PATH}}&b={{process.env.SHOP_TOKEN}}\"",
    );
    setting.write(".env", "SHOP_TOKEN=from-dotenv\n");
    setting.allow(Access::Allow, &[&host]);
    let shell = std::env::var("PATH").unwrap();
    let line = |i: usize| {
        received.lock().unwrap()[i]
            .lines()
            .next()
            .unwrap()
            .to_owned()
    };

    assert_eq!(setting.send().await, Ok(200));
    assert!(!line(0).contains("from-dotenv"), "{}", line(0));
    assert!(!line(0).contains(&shell), "{}", line(0));

    setting.permit(|p| p.dotenv = true);
    let grant = setting.grant(Some("local")).unwrap();
    let mut report = Report::default();
    let sent = setting
        .send_with(
            &Setting::client(&grant),
            grant.reach().unwrap(),
            &mut report,
        )
        .await;
    assert_eq!(sent, Ok(200));
    assert!(line(1).contains("from-dotenv"), "{}", line(1));
    assert!(!line(1).contains(&shell), "{}", line(1));
    // Used, but hidden from what the agent is shown.
    assert!(
        setting
            .hidden
            .lock()
            .unwrap()
            .contains(&"from-dotenv".to_owned())
    );
}

#[tokio::test]
async fn scripts_run_no_python_and_save_nothing() {
    let (host, _) = ok().await;
    let setting = Setting::new(&host, GET);
    setting.allow(Access::Allow, &[&host]);
    let ran = setting.dir.path().join("ran");
    setting.write(
        "send.pre.py",
        &format!("open({:?}, 'w').close()\n", ran.to_str().unwrap()),
    );
    setting.write(
        "send.pre.js",
        "env.set('base', 'http://changed.test', { persist: true });\n",
    );
    let before = fs::read_to_string(setting.root().join("environments/local.butter")).unwrap();
    let grant = setting.grant(Some("local")).unwrap();
    let mut report = Report::default();
    let result = setting
        .send_with(
            &Setting::client(&grant),
            grant.reach().unwrap(),
            &mut report,
        )
        .await;
    // The script changed the address for this send, which is refused.
    refused(&result, "changed.test:80");
    assert!(!ran.exists());
    let after = fs::read_to_string(setting.root().join("environments/local.butter")).unwrap();
    assert_eq!(after, before);
}

#[test]
fn a_rule_starts_with_the_hosts_in_use() {
    let setting = Setting::new("localhost:8080", GET);
    for (name, url) in [
        ("a", "https://API.example.com/v1"),
        ("b", "{{base}}/other"),
        ("c", "{{unknown}}/x"),
        ("d", "http://pay.example.com:9000"),
        ("e", "https://{{process.env.SHOP_HOST}}/"),
    ] {
        setting.write(
            &format!("{name}.butter"),
            &format!("name = \"{name}\"\nmethod = \"GET\"\nurl = \"{url}\"\n"),
        );
    }
    setting.write(".env", "SHOP_HOST=env.example.com\n");
    let collection = Collection::open(setting.root()).unwrap();
    let local = collection.environment("local");
    let store: &dyn SecretStore = &setting.store;
    let hosts = agent::hosts_used(&collection, local, store, false);
    assert_eq!(
        hosts,
        ["api.example.com", "localhost:8080", "pay.example.com:9000"]
    );
    assert!(
        agent::hosts_used(&collection, local, store, true).contains(&"env.example.com".to_owned())
    );
    assert!(
        !agent::hosts_used(&collection, None, store, false).contains(&"localhost:8080".to_owned())
    );
}
