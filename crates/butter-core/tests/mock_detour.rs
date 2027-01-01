//! A collection's own requests sent to its mock server, and the others not.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use butter_core::collection::Collection;
use butter_core::http::{Client, Options, Proxy, ProxyRules};
use butter_core::mock::server::{Server, Settings};
use butter_core::mock::{Answered, Detour, Mock};
use butter_core::runner::{self, Event, Ran, RanResult, Runner};
use butter_core::script::Limits;
use butter_core::secrets::MemoryStore;
use butter_core::sending::{Memory, PythonAccess};
use butter_core::specification::Specifications;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// A real server, which says so, and the paths it was asked for.
async fn real() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let paths: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&paths);
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = vec![0; 8192];
            let n = socket.read(&mut data).await.unwrap();
            let text = String::from_utf8_lossy(&data[..n]).into_owned();
            let path = text.split(' ').nth(1).unwrap_or_default().to_owned();
            log.lock().unwrap().push(path);
            let response = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nreal";
            let _ = socket.write_all(response.as_bytes()).await;
        }
    });
    (format!("http://{address}"), paths)
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn request(root: &Path, order: u8, name: &str, url: &str) {
    let text = format!("name = \"{name}\"\norder = {order}\nmethod = \"GET\"\nurl = \"{url}\"\n");
    write(root, &format!("{name}.butter"), &text);
}

/// An example saved from `url`, with what its `[example.response]` says.
fn example(root: &Path, name: &str, url: &str, response: &str) {
    let text = format!(
        "[[example]]\nname = \"Saved\"\n\n[example.request]\nmethod = \"GET\"\nurl = \"{url}\"\n\n[example.response]\n{response}"
    );
    write(root, &format!("{name}.examples.toml"), &text);
}

/// Runs the collection in `root` with its own requests sent to a mock server.
async fn run(root: &Path, environment: Option<&str>) -> (Vec<Ran>, Memory) {
    let collection = Collection::open(root).unwrap();
    let mock = Mock::of(&collection, &Specifications::default());
    let settings = Arc::new(Settings::new(mock, Duration::ZERO));
    let server = Server::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let port = server.address().port();
    tokio::spawn(server.run(Arc::clone(&settings), |_| {}));

    let mut client = Client::new();
    client.use_detour(Detour::new(settings, port));
    let store = MemoryStore::new();
    let settings = runner::Settings::default();
    let runner = Runner {
        collection: &collection,
        start: Path::new(""),
        environment: environment.and_then(|name| collection.environment(name)),
        secrets: &store,
        overrides: None,
        client: &client,
        options: &Options::default(),
        limits: Limits::default(),
        settings: &settings,
        cancel: &Arc::default(),
        python: PythonAccess::Undecided,
        reach: butter_core::prepare::Reach::Everything,
        specifications: None,
        others: None,
        compared_with: None,
        check_tests: false,
        before_each: None,
    };
    let (mut ran, mut memory) = (Vec::new(), Memory::new());
    runner
        .run(&mut memory, |event| {
            if let Event::Done(done) = event {
                ran.push(*done);
            }
        })
        .await;
    (ran, memory)
}

fn body(ran: &Ran) -> String {
    match &ran.result {
        RanResult::Response(exchange) => {
            String::from_utf8_lossy(&exchange.response().body).into_owned()
        }
        RanResult::NotSent(err) => panic!("{}: {err}", ran.name),
        _ => panic!("{} wasn't sent", ran.name),
    }
}

fn environment(root: &Path, name: &str, base: &str) {
    let text = format!("vars = [{{ name = \"base\", value = \"{base}\" }}]\n");
    write(root, &format!("environments/{name}.butter"), &text);
}

#[tokio::test]
async fn only_the_collections_own_requests_go_to_the_mock_server() {
    let (own, own_paths) = real().await;
    let (other, other_paths) = real().await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.butter", "format = 1\nname = \"Shop\"\n");
    environment(root, "local", &format!("{own}/v1"));
    environment(root, "live", "https://api.shop.test");
    let json = "status = 200\n\n[example.response.body]\ntype = \"json\"\ncontent = '{\"token\":\"made up\"}'\n";
    request(root, 1, "order", "{{base}}/orders/7?full=1");
    example(root, "order", "{{base}}/orders/7?full=1", json);
    write(
        root,
        "order.post.js",
        "pm.environment.set('token', res.body.token);\nbru.setEnvVar('kept', res.body.token, { persist: true });\n",
    );
    // Written out, and the same server.
    request(root, 2, "written", &format!("{own}/v1/written"));
    // The server of an environment that isn't chosen.
    request(root, 3, "live", "https://api.shop.test/orders/7");
    request(root, 4, "other", &format!("{other}/rates"));
    // What an example leads to stays there too.
    request(root, 5, "moved", "{{base}}/moved");
    example(
        root,
        "moved",
        "{{base}}/moved",
        &format!(
            "status = 302\nheaders = [{{ name = \"Location\", value = \"{own}/v1/orders/7?full=1\" }}]\n"
        ),
    );

    let (ran, memory) = run(root, Some("local")).await;
    let mocked: Vec<_> = ran.iter().map(|r| r.report.mocked.clone()).collect();
    let saved = Some(Answered::Example("Saved".to_owned()));
    assert_eq!(
        mocked,
        [
            saved.clone(),
            Some(Answered::NoAnswer),
            saved.clone(),
            None,
            saved
        ]
    );
    assert!(body(&ran[0]).contains("made up"));
    assert!(body(&ran[4]).contains("made up"));
    assert_eq!(body(&ran[3]), "real");
    assert_eq!(*own_paths.lock().unwrap(), [""; 0]);
    assert_eq!(*other_paths.lock().unwrap(), ["/rates"]);

    // What a made-up response gives is there for the next request, and not
    // written to the environment's file.
    let values = memory.environment("local");
    assert_eq!(values["token"].as_deref(), Some("made up"));
    assert_eq!(values["kept"].as_deref(), Some("made up"));
    let file = fs::read_to_string(root.join("environments/local.butter")).unwrap();
    assert!(!file.contains("made up"), "{file}");
}

#[tokio::test]
async fn an_address_without_a_value_isnt_needed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.butter", "format = 1\nname = \"Shop\"\n");
    environment(root, "live", "https://api.shop.test");
    request(root, 1, "order", "{{base}}/orders/{{id}}");
    example(
        root,
        "order",
        "{{base}}/orders/7",
        "status = 200\n\n[example.response.body]\ntype = \"text\"\ncontent = 'fine'\n",
    );
    let (ran, _) = run(root, None).await;
    assert_eq!(body(&ran[0]), "fine");
    assert!(!ran[0].needs_environment);
    let warnings = ran[0].warnings.join("\n");
    assert!(warnings.contains("{{id}}"), "{warnings}");
    assert!(!warnings.contains("{{base}}"), "{warnings}");
}

#[tokio::test]
async fn a_proxy_isnt_used_for_the_mock_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "collection.butter", "format = 1\nname = \"Shop\"\n");
    request(root, 1, "order", "https://api.shop.test/orders/7");
    let collection = Collection::open(root).unwrap();
    let mock = Mock::of(&collection, &Specifications::default());
    let settings = Arc::new(Settings::new(mock, Duration::ZERO));
    let server = Server::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
    let port = server.address().port();
    tokio::spawn(server.run(Arc::clone(&settings), |_| {}));
    let mut client = Client::new();
    // Nothing listens there.
    client.use_proxies(ProxyRules::all(Proxy::parse("http://127.0.0.1:9").unwrap()));
    client.use_detour(Detour::new(settings, port));
    let url = "https://api.shop.test/orders/7";
    let request = butter_core::http::HttpRequest::new("GET", url);
    let exchange = client
        .send_written(url, &request, &Options::default())
        .await
        .unwrap();
    assert_eq!(exchange.response().status, 404);
    assert!(exchange.hops[0].request.url.starts_with("http://127.0.0.1"));
}
