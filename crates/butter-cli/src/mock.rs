//! `butter mock`: a server that answers as the API of a collection would.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, ExitStatus};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use butter_core::collection::{Collection, Node, environments_dir};
use butter_core::import::operation_key;
use butter_core::mock::server::{Exchange, Server, Settings, next_free};
use butter_core::mock::{Choice, Mock, Origin, Reason};
use butter_core::specification::{Specification, Specifications};
use serde_json::json;
#[cfg(unix)]
use tokio::process::Child;
use tokio::process::Command;

use crate::import::plural;
use crate::report::usage_error;
use crate::style::{self, BOLD, DIM, WARN};
use crate::{Format, MockArgs, Outcome};

/// How often the files are looked at for changes.
const LOOK: Duration = Duration::from_secs(1);

/// What the answers are made from.
enum Source {
    Collection {
        root: PathBuf,
        spec: Option<PathBuf>,
    },
    Specification(PathBuf),
}

/// What was read of it.
struct Read {
    mock: Mock,
    name: String,
    /// Files that can't be read, and so don't answer.
    problems: Vec<String>,
    stamps: Stamps,
}

/// The files that were read, and when they last changed.
type Stamps = BTreeMap<PathBuf, Option<(SystemTime, u64)>>;

/// The address, for the command that runs beside the server.
const URL: &str = "BUTTER_MOCK_URL";

/// Where the server says what it does. Beside a command that is standard
/// error, so that standard output is the command's alone.
#[derive(Clone, Copy)]
struct Log {
    output: Format,
    beside: bool,
}

impl Log {
    fn line(self, line: &str) {
        if self.beside {
            // The command goes on, even when nobody reads this.
            let _ = writeln!(anstream::stderr(), "{line}");
        } else if writeln!(anstream::stdout(), "{line}").is_err() {
            // The reader went away, as in `butter mock | head`.
            std::process::exit(0);
        }
    }
}

/// Says what the server goes on without, even when nobody reads it.
fn warning(text: &str) {
    let _ = writeln!(anstream::stderr(), "{WARN}warning:{WARN:#} {text}");
}

/// Exits as the command beside it does. Without one, it runs until it is
/// stopped.
pub async fn mock(args: MockArgs) -> ExitCode {
    // A client that goes away before its answer would otherwise stop the
    // server. The signal stays caught when this is dropped.
    #[cfg(unix)]
    let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::pipe());
    serve(&args).await.unwrap_or_else(|message| {
        usage_error(&message);
        ExitCode::from(Outcome::Usage as u8)
    })
}

async fn serve(args: &MockArgs) -> Result<ExitCode, String> {
    let log = Log {
        output: args.output,
        beside: !args.command.is_empty(),
    };
    let source = Source::of(args)?;
    let Read {
        mut mock,
        name,
        problems,
        stamps,
    } = source.read()?;
    if mock.routes().is_empty() {
        return Err(format!("{name} has no requests to answer"));
    }
    choose(&mut mock, &args.answer)?;
    for problem in &problems {
        warning(problem);
    }
    let ip = if args.lan {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let server = bind(SocketAddr::from((ip, args.port))).await?;
    let started = Started::new(&mock, name, server.address(), args);
    log.line(&started.text(log));

    let settings = Arc::new(Settings::new(mock, args.delay));
    let running = server.run(Arc::clone(&settings), move |exchange| {
        log.line(&match log.output {
            Format::Pretty => pretty(&exchange),
            Format::Json => json(&exchange),
        });
    });
    tokio::select! {
        () = running => unreachable!("the server runs until it is stopped"),
        never = follow(source, stamps, &settings, &args.answer) => match never {},
        ended = beside(&args.command, &started.urls[0]) => ended,
    }
}

/// Runs the command with the server's address, and exits as it does.
async fn beside(command: &[String], url: &str) -> Result<ExitCode, String> {
    let Some((program, args)) = command.split_first() else {
        return std::future::pending().await;
    };
    let failed = |err| format!("can't run `{program}`: {err}");
    #[cfg(unix)]
    let mut stop = {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::terminate()).map_err(failed)?
    };
    let mut child = Command::new(program)
        .args(args)
        .env(URL, url)
        .spawn()
        .map_err(failed)?;
    // Ctrl+C reaches the command too, which decides what to do with it. The
    // server answers until the command has ended.
    #[cfg(unix)]
    let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
    #[cfg(unix)]
    let status = loop {
        tokio::select! {
            status = child.wait() => break status,
            _ = stop.recv() => terminate(&child),
        }
    };
    #[cfg(not(unix))]
    let status = child.wait().await;
    status.map(exit_code).map_err(failed)
}

/// Passes on a request to stop, which only this process got.
#[cfg(unix)]
fn terminate(child: &Child) {
    let id = child.id().and_then(|id| i32::try_from(id).ok());
    if let Some(id) = id.and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process(id, rustix::process::Signal::TERM);
    }
}

/// The command's own code, or what a shell says when a signal ended it.
fn exit_code(status: ExitStatus) -> ExitCode {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(not(unix))]
    let signal: Option<i32> = None;
    let code = status.code().or(signal.map(|signal| 128 + signal));
    ExitCode::from(code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1))
}

async fn bind(address: SocketAddr) -> Result<Server, String> {
    match Server::bind(address).await {
        Ok(server) => Ok(server),
        Err(err) if err.kind() == ErrorKind::AddrInUse => {
            let other = next_free(address)
                .await
                .map_or_default(|port| format!(": use --port {port}"));
            Err(format!(
                "port {} is in use by another program{other}",
                address.port()
            ))
        }
        Err(err) => Err(format!("can't use port {}: {err}", address.port())),
    }
}

impl Source {
    fn of(args: &MockArgs) -> Result<Self, String> {
        let shown = args.path.display();
        let path = fs::canonicalize(&args.path).map_err(|_| format!("`{shown}` does not exist"))?;
        if path.is_file() {
            if args.spec.is_some() {
                return Err(format!(
                    "--spec goes with a collection, and `{shown}` is a file"
                ));
            }
            return Ok(Self::Specification(path));
        }
        let root = Collection::find_root(&path).ok_or_else(|| {
            format!("`{shown}` is not inside a collection, or an API description")
        })?;
        let spec = args.spec.clone();
        Ok(Self::Collection { root, spec })
    }

    fn read(&self) -> Result<Read, String> {
        let (root, spec) = match self {
            Self::Specification(file) => {
                // Looked at first, so that a change while reading is seen.
                let stamps = stamps([file.clone()]);
                let specification = Specification::read(file)?;
                let name = specification.title().map_or_else(
                    || file.file_name().unwrap_or_default().display().to_string(),
                    str::to_owned,
                );
                return Ok(Read {
                    mock: Mock::of_specification(&specification),
                    name,
                    problems: Vec::new(),
                    stamps,
                });
            }
            Self::Collection { root, spec } => (root, spec),
        };
        let collection = Collection::open(root).map_err(|err| err.to_string())?;
        let specifications = match spec {
            Some(file) => Specifications::one(Specification::read(file)?),
            None => Specifications::of(&collection),
        };
        let mut files = files(&collection);
        files.extend(
            specifications
                .all()
                .map(|(_, specification)| specification.file().to_path_buf()),
        );
        let mock = Mock::of(&collection, &specifications);
        let unread = collection.problems.iter().map(ToString::to_string);
        Ok(Read {
            problems: unread.chain(mock.problems().iter().cloned()).collect(),
            mock,
            stamps: stamps(files),
            name: collection.name,
        })
    }
}

/// The files and folders of a collection. A folder changes when something
/// is added to it.
fn files(collection: &Collection) -> Vec<PathBuf> {
    fn inside(items: &[Node], out: &mut Vec<PathBuf>) {
        for item in items {
            match item {
                Node::Folder(folder) => {
                    out.push(folder.path.clone());
                    inside(&folder.items, out);
                }
                Node::Request(entry) => {
                    out.push(entry.path.clone());
                    out.push(entry.path.with_extension("examples.toml"));
                }
            }
        }
    }
    let environments = environments_dir(&collection.root);
    let mut out = vec![
        PathBuf::new(),
        collection.format.collection_file().into(),
        environments.clone(),
    ];
    inside(&collection.items, &mut out);
    // One that couldn't be read is worth looking at again.
    out.extend(collection.problems.iter().map(|p| p.path.clone()));
    let environments = fs::read_dir(environments).into_iter().flatten().flatten();
    out.extend(environments.map(|entry| entry.path()));
    // Those with their whole path stay as they are.
    out.iter().map(|path| collection.root.join(path)).collect()
}

fn stamps(files: impl IntoIterator<Item = PathBuf>) -> Stamps {
    let stamp = |path: &Path| {
        let about = fs::metadata(path).ok()?;
        Some((about.modified().ok()?, about.len()))
    };
    files
        .into_iter()
        .map(|path| {
            let stamp = stamp(&path);
            (path, stamp)
        })
        .collect()
}

/// Reads the files again when they change. While one of them can't be read,
/// such as in the middle of an edit, the answers stay as they were.
async fn follow(
    source: Source,
    mut known: Stamps,
    settings: &Settings,
    chosen: &[(String, String)],
) -> Infallible {
    let source = Arc::new(source);
    let mut wait = LOOK;
    let mut last = Vec::new();
    loop {
        tokio::time::sleep(wait).await;
        let (from, started) = (Arc::clone(&source), Instant::now());
        let looked = tokio::task::spawn_blocking(move || {
            let now = stamps(known.keys().cloned());
            if now == known {
                (known, None)
            } else {
                (now, Some(from.read()))
            }
        });
        let (now, read) = looked.await.expect("looking at files doesn't panic");
        known = now;
        // A slow disk is left alone most of the time.
        wait = LOOK.max(started.elapsed() * 10);
        let mut problems = Vec::new();
        match read {
            None => continue,
            Some(Ok(mut read)) => {
                problems.append(&mut read.problems);
                // An example that is gone can't be the answer any more.
                for one in chosen {
                    problems.extend(choose(&mut read.mock, std::slice::from_ref(one)).err());
                }
                known = read.stamps;
                settings.set_mock(read.mock);
            }
            Some(Err(message)) => problems.push(message),
        }
        for problem in problems.iter().filter(|p| !last.contains(*p)) {
            warning(problem);
        }
        last = problems;
    }
}

/// Makes each `REQUEST=ANSWER` the answer that is always given.
fn choose(mock: &mut Mock, answers: &[(String, String)]) -> Result<(), String> {
    for (request, answer) in answers {
        let routes = named(mock, request);
        let Some(&first) = routes.first() else {
            return Err(format!(
                "there is no request `{request}` to answer: give its name, or its method and path such as \"GET /orders/{{id}}\""
            ));
        };
        let found = routes
            .iter()
            .find_map(|&ix| Some((ix, choice(mock, ix, answer)?)));
        let Some((route, choice)) = found else {
            let has = answers_of(mock, &routes);
            let name = &mock.routes()[first].name;
            return Err(if has.is_empty() {
                format!("{name} has no answers to choose from: save an example of it")
            } else {
                format!(
                    "{name} has no answer `{answer}`; it has: {}",
                    has.join(", ")
                )
            });
        };
        mock.choose(route, Some(choice));
    }
    Ok(())
}

/// The routes called `request`, or with this method and path.
fn named(mock: &Mock, request: &str) -> Vec<usize> {
    let request = request.trim();
    let places = |fits: &dyn Fn(&butter_core::mock::Route) -> bool| -> Vec<usize> {
        let routes = mock.routes().iter().enumerate();
        routes.filter(|(_, r)| fits(r)).map(|(ix, _)| ix).collect()
    };
    let by_name = places(&|route| route.name.eq_ignore_ascii_case(request));
    match request.split_once(char::is_whitespace) {
        Some((method, path)) if by_name.is_empty() && path.trim().starts_with('/') => {
            let key = operation_key(method, path.trim());
            places(&|route| operation_key(&route.method, &route.path) == key)
        }
        _ => by_name,
    }
}

/// The example with this name or status, or what the description has for
/// the status.
fn choice(mock: &Mock, route: usize, answer: &str) -> Option<Choice> {
    let route = &mock.routes()[route];
    let answer = answer.trim();
    let status = answer.parse::<u16>().ok();
    let examples = &route.examples;
    let example = examples
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(answer))
        .or_else(|| {
            examples
                .iter()
                .find(|e| status.is_some() && e.response.status == status)
        });
    if let Some(example) = example {
        return Some(Choice::Example(example.name.clone()));
    }
    let status = status.filter(|s| (200..1000).contains(s))?;
    route.describes(status).then_some(Choice::Status(status))
}

/// The answers to choose from, as they are given to `--answer`.
fn answers_of(mock: &Mock, routes: &[usize]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for &ix in routes {
        let route = &mock.routes()[ix];
        let examples = route.examples.iter().map(|e| e.name.clone());
        let described = route.described.iter().map(|d| match d.code.as_str() {
            "default" => "any other status".to_owned(),
            code => code.to_owned(),
        });
        for answer in examples.chain(described) {
            if !out.contains(&answer) {
                out.push(answer);
            }
        }
    }
    out
}

/// What is said once the server can be used.
struct Started {
    name: String,
    /// For this computer first, then for others.
    urls: Vec<String>,
    requests: usize,
    answered: usize,
}

impl Started {
    fn new(mock: &Mock, name: String, address: SocketAddr, args: &MockArgs) -> Self {
        let port = address.port();
        let mut urls = vec![format!("http://127.0.0.1:{port}")];
        if args.lan {
            urls.extend(own_address().map(|ip| format!("http://{ip}:{port}")));
        }
        Self {
            name,
            urls,
            requests: mock.routes().len(),
            answered: mock.routes().iter().filter(|r| r.has_answer()).count(),
        }
    }

    fn text(&self, log: Log) -> String {
        let (name, count) = (&self.name, self.requests);
        if log.output == Format::Json {
            return json!({
                "event": "started",
                "name": name,
                "url": self.urls[0],
                "urls": self.urls,
                "requests": count,
                "answered": self.answered,
            })
            .to_string();
        }
        let mut lines = vec![format!(
            "{BOLD}{name}{BOLD:#} on {BOLD}{}{BOLD:#}",
            self.urls[0]
        )];
        let others = self.urls[1..].iter();
        lines.extend(others.map(|url| format!("For other devices: {BOLD}{url}{BOLD:#}")));
        let requests = plural(count, "request", "requests");
        let with = if self.answered == count {
            String::new()
        } else {
            format!(", {} with an answer", self.answered)
        };
        let stop = if log.beside { "" } else { " Stop with Ctrl+C." };
        lines.push(format!("{requests}{with}.{stop}\n"));
        lines.join("\n")
    }
}

/// This computer's address in its network. Nothing is sent: the system only
/// says which one it would send from.
fn own_address() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address for documentation, which is nobody's.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

fn pretty(exchange: &Exchange) -> String {
    let at = jiff::Timestamp::try_from(exchange.at)
        .unwrap_or_default()
        .to_zoned(jiff::tz::TimeZone::system())
        .strftime("%H:%M:%S");
    let (method, status) = (&exchange.method, exchange.status());
    let (method_style, status_style) = (style::method(method), style::status(status));
    let by = if let Ok(answer) = &exchange.outcome {
        let from = match &answer.origin {
            Origin::Example(name) => format!("Example, {name}"),
            Origin::Specification => "Specification".to_owned(),
        };
        format!("{DIM}{from}{DIM:#}")
    } else {
        let why = exchange.problem().unwrap_or_default();
        format!("{WARN}{why}{WARN:#}")
    };
    format!(
        "{DIM}{at}{DIM:#}  {method_style}{method:<7}{method_style:#} {:<24} {status_style}{status}{status_style:#}  {by}",
        exchange.target
    )
}

fn json(exchange: &Exchange) -> String {
    let at = jiff::Timestamp::try_from(exchange.at).unwrap_or_default();
    let mut line = json!({
        "event": "request",
        "at": format!("{at:.3}"),
        "method": exchange.method,
        "target": exchange.target,
        "status": exchange.status(),
        "duration_ms": u64::try_from(exchange.took.as_millis()).unwrap_or(u64::MAX),
    });
    match &exchange.outcome {
        Ok(answer) => {
            let route = &exchange.mock.routes()[answer.route];
            line["request"] = json!(route.name);
            line["file"] = json!(route.request.as_ref().map(|f| f.display().to_string()));
            match &answer.origin {
                Origin::Example(name) => {
                    line["from"] = json!("example");
                    line["example"] = json!(name);
                }
                Origin::Specification => line["from"] = json!("specification"),
            }
            line["reason"] = json!(match answer.reason {
                Reason::BestMatch => "best_match",
                Reason::Chosen => "chosen",
                Reason::Asked => "asked",
            });
        }
        Err(_) => line["problem"] = json!(exchange.problem()),
    }
    line.to_string()
}
