//! API descriptions that come from an address: fetching them, and keeping
//! a copy for each environment.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread;

use butter_core::collection::{Collection, EnvironmentFile, Format, ImportSettings};
use butter_core::http::Client;
use butter_core::import::{self, Options};
use butter_core::local::LocalSettings;
use butter_core::model::{Environment, Variable};
use butter_core::secrets::MemoryStore;
use butter_core::specification::address::{
    Address, address, fetch, follow, is_address, remember_address, with_variables,
};
use butter_core::specification::sync::{Changes, Kind};
use butter_core::specification::{Link, Remembered, Specifications, files, forget, links};
use butter_core::vars::Variables;

const FORMATS: [Format; 3] = [Format::Butter, Format::Bru, Format::OpenCollection];
const ADDRESS: &str = "{{baseUrl}}/openapi.json";

/// As a web framework writes it: on one line, without servers, and with ids made
/// from the path.
fn described(version: &str, path: &str, id: &str) -> String {
    format!(
        r#"{{"openapi":"3.1.0","info":{{"title":"Shop","version":"{version}"}},"paths":{{"{path}":{{"get":{{"summary":"List Orders","operationId":"{id}","responses":{{"200":{{"description":"Orders"}}}}}}}}}}}}"#
    )
}

fn first() -> String {
    described("1", "/orders", "list_orders_orders_get")
}

struct Shop {
    dir: tempfile::TempDir,
}

impl Shop {
    fn new(format: Format) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let shop = Self { dir };
        fs::create_dir(shop.root()).unwrap();
        Collection::create(&shop.root(), "Shop", format).unwrap();
        let options = Options {
            address: Some("http://localhost:8000/openapi.json".into()),
            ..Options::default()
        };
        let import = import::read(&first(), &options).unwrap();
        shop.collection()
            .add_import(
                Path::new(""),
                &import,
                ImportSettings::Collection,
                &MemoryStore::default(),
            )
            .unwrap();
        let from = shop.root().join("environments");
        for entry in fs::read_dir(&from).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        for (name, url) in [
            ("Local", "http://localhost:8000"),
            ("Staging", "https://staging.shop.test/api"),
            ("Production", "https://shop.test/api"),
        ] {
            shop.environment(name, url);
        }
        shop
    }

    fn environment(&self, name: &str, url: &str) {
        let collection = self.collection();
        collection.create_environment(name).unwrap();
        let path = self.root().join(collection.environment_file(name));
        let mut file = EnvironmentFile::open(path).unwrap();
        file.set_environment(&Environment {
            name: name.to_owned(),
            color: None,
            variables: vec![Variable {
                name: "baseUrl".into(),
                value: url.into(),
                enabled: true,
                secret: false,
            }],
        });
        file.save().unwrap();
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("shop")
    }

    fn collection(&self) -> Collection {
        Collection::open(self.root()).unwrap()
    }

    fn remember(&self) {
        let remembered = remember_address(&self.collection(), Path::new(""), ADDRESS, None);
        assert_eq!(remembered, Ok(Remembered::InCollection(ADDRESS.into())));
    }

    fn address(&self) -> Address {
        address(&self.collection(), Path::new("")).unwrap()
    }

    fn save(&self, environment: &str, text: &str) -> bool {
        self.address()
            .save(&self.collection(), Some(environment), text)
            .unwrap()
            .changed
    }

    fn version_for(&self, environment: Option<&str>) -> String {
        let specifications = Specifications::of_environment(&self.collection(), environment);
        assert_eq!(specifications.problems().next(), None);
        let (_, one) = specifications.all().next().unwrap();
        fs::read_to_string(one.file())
            .unwrap()
            .split("\"version\": \"")
            .nth(1)
            .unwrap()[..1]
            .to_owned()
    }
}

#[test]
fn an_address_is_told_from_a_file() {
    for text in [
        "http://localhost:8000/openapi.json",
        "{{baseUrl}}/openapi.json",
        " https://a.test/x.yaml ",
    ] {
        assert!(is_address(text), "{text}");
    }
    for text in ["../openapi.yaml", "openapi.json", "C:/apis/openapi.json"] {
        assert!(!is_address(text), "{text}");
    }
}

#[test]
fn each_environment_has_its_own_copy() {
    for format in FORMATS {
        let shop = Shop::new(format);
        shop.remember();
        let problems = Specifications::of(&shop.collection());
        let problem = problems.problems().next().unwrap().to_owned();
        assert!(
            problem.contains("wasn't fetched yet: use `butter spec sync --fetch`"),
            "{problem}"
        );

        assert!(shop.save("Local", &first()));
        assert!(!shop.save("Local", &first()));
        assert!(shop.save("Staging", &described("2", "/orders", "x")));
        // Readable differences in Git.
        let copy = fs::read_to_string(shop.root().join("spec-copy.Local.json")).unwrap();
        assert!(copy.contains("\n  \"openapi\": \"3.1.0\",\n"), "{copy}");

        assert_eq!(shop.address().follows.as_deref(), Some("Local"));
        assert_eq!(shop.version_for(Some("Local")), "1");
        assert_eq!(shop.version_for(Some("staging")), "2");
        // Without one of its own, that of the one the requests follow.
        assert_eq!(shop.version_for(Some("Production")), "1");
        assert_eq!(shop.version_for(None), "1");

        follow(&shop.collection(), Path::new(""), "staging").unwrap();
        assert_eq!(shop.address().follows.as_deref(), Some("Staging"));
        assert_eq!(shop.version_for(None), "2");
        assert_eq!(shop.version_for(Some("Production")), "2");
        let [(_, file)] = files(&shop.collection()).try_into().unwrap();
        assert_eq!(file, shop.root().join("spec-copy.Staging.json"));

        // The settings are still ones Butter reads whole, and the copies
        // aren't taken for requests.
        let collection = shop.collection();
        assert_eq!(collection.problems, []);
        assert_eq!(collection.requests().len(), 1);
        assert_eq!(collection.environments.len(), 3);

        let local = LocalSettings::load(&shop.root()).unwrap();
        assert!(shop.address().fetched(&local, Some("Local")).is_some());
        assert_eq!(shop.address().fetched(&local, Some("Production")), None);
    }
}

#[test]
fn yaml_replaces_json_and_back() {
    let shop = Shop::new(Format::Butter);
    shop.remember();
    shop.save("Local", &first());
    let yaml = "openapi: 3.0.3\ninfo: {title: Shop, version: '3'}\npaths: {}\n";
    assert!(shop.save("Local", yaml));
    assert!(!shop.root().join("spec-copy.Local.json").exists());
    let kept = fs::read_to_string(shop.root().join("spec-copy.Local.yaml")).unwrap();
    assert_eq!(kept, yaml);
    assert!(shop.save("Local", &first()));
    assert!(!shop.root().join("spec-copy.Local.yaml").exists());
}

#[test]
fn copies_follow_their_environment() {
    for format in FORMATS {
        let shop = Shop::new(format);
        shop.remember();
        shop.save("Local", &first());
        shop.save("Staging", &described("2", "/orders", "x"));
        shop.collection()
            .rename_environment("Local", "My machine")
            .unwrap();
        assert_eq!(shop.address().follows.as_deref(), Some("My machine"));
        assert_eq!(shop.version_for(Some("My machine")), "1");
        let local = LocalSettings::load(&shop.root()).unwrap();
        assert!(shop.address().fetched(&local, Some("My machine")).is_some());

        shop.collection().delete_environment("My machine").unwrap();
        assert!(!shop.root().join("spec-copy.My machine.json").exists());
        // Another one is followed rather than none.
        assert_eq!(shop.address().follows.as_deref(), Some("Staging"));
    }
}

#[test]
fn an_address_without_variables_is_the_same_for_all() {
    let shop = Shop::new(Format::Butter);
    let text = "https://shop.test/openapi.json";
    remember_address(&shop.collection(), Path::new(""), text, Some("Local")).unwrap();
    shop.save("Staging", &first());
    assert!(shop.root().join("spec-copy.json").is_file());
    assert_eq!(shop.address().follows, None);
    assert_eq!(shop.version_for(Some("Production")), "1");
    let settings = fs::read_to_string(shop.root().join("collection.butter")).unwrap();
    assert!(
        !settings.contains("specification_environment"),
        "{settings}"
    );
}

#[test]
fn another_address_or_none_drops_the_copies() {
    for format in FORMATS {
        let shop = Shop::new(format);
        shop.remember();
        shop.save("Local", &first());
        // The same one again keeps them.
        remember_address(&shop.collection(), Path::new(""), ADDRESS, Some("Local")).unwrap();
        assert!(shop.root().join("spec-copy.Local.json").is_file());
        // A file of the user's own with such a name isn't one of them.
        fs::write(shop.root().join("spec-copying.json"), "{}").unwrap();
        forget(&shop.collection(), Path::new("")).unwrap();
        assert!(!shop.root().join("spec-copy.Local.json").exists());
        assert!(shop.root().join("spec-copying.json").exists());
        assert_eq!(links(&shop.collection()), []);
        assert_eq!(address(&shop.collection(), Path::new("")), None);
    }
}

#[test]
fn converting_keeps_the_address_and_its_copies() {
    for (from, to) in [
        (Format::Butter, Format::Bru),
        (Format::Bru, Format::OpenCollection),
        (Format::OpenCollection, Format::Butter),
    ] {
        let shop = Shop::new(from);
        shop.remember();
        shop.save("Local", &first());
        shop.save("Staging", &described("2", "/orders", "x"));
        follow(&shop.collection(), Path::new(""), "Staging").unwrap();
        let target = shop.dir.path().join("converted");
        shop.collection()
            .convert(to, Some(&target))
            .unwrap()
            .apply(&MemoryStore::default(), &MemoryStore::default())
            .unwrap();
        let converted = Collection::open(&target).unwrap();
        let found = links(&converted);
        let [(_, Link::Address(address))] = found.as_slice() else {
            panic!("an address");
        };
        assert_eq!(address.text, ADDRESS);
        assert_eq!(address.follows.as_deref(), Some("Staging"));
        assert_eq!(Specifications::of(&converted).problems().next(), None);
    }
}

#[test]
fn an_address_is_written_with_the_variable_it_starts_with() {
    let shop = Shop::new(Format::Butter);
    let written = |url: &str, first: Option<&str>| {
        with_variables(&shop.collection(), Path::new(""), url, first)
    };
    assert_eq!(
        written("http://localhost:8000/openapi.json", None),
        (ADDRESS.into(), Some("Local".into()))
    );
    assert_eq!(
        written("https://staging.shop.test/api/openapi.json", Some("Local")),
        (ADDRESS.into(), Some("Staging".into()))
    );
    // Neither a longer port nor another host.
    for url in [
        "http://localhost:80001/openapi.json",
        "https://elsewhere.test/openapi.json",
    ] {
        assert_eq!(written(url, None), (url.into(), None));
    }
}

#[test]
fn an_address_needs_its_variables() {
    let shop = Shop::new(Format::Butter);
    shop.remember();
    let resolve = |environment| {
        shop.address()
            .resolve(&shop.collection(), environment, &MemoryStore::default())
    };
    assert_eq!(
        resolve(Some("Staging")).unwrap().text,
        "https://staging.shop.test/api/openapi.json"
    );
    let why = resolve(None).unwrap_err();
    assert!(why.contains("{{baseUrl}}/openapi.json"), "{why}");
    shop.environment("Empty", "");
    let why = resolve(Some("Empty")).unwrap_err();
    assert!(why.contains("Empty has no host for it"), "{why}");
}

#[test]
fn a_move_is_told_when_the_id_changed_with_the_path() {
    let shop = Shop::new(Format::Butter);
    shop.remember();
    shop.save("Local", &first());
    shop.save(
        "Local",
        &described("2", "/v2/orders", "list_orders_v2_orders_get"),
    );
    let collection = shop.collection();
    let specifications = Specifications::of(&collection);
    let (dir, specification) = specifications.all().next().unwrap();
    let changes = Changes::of(&collection, dir, specification).unwrap();
    let [change] = changes.list.as_slice() else {
        panic!("one change: {:?}", changes.list);
    };
    let Kind::Changed { moved_from, .. } = &change.kind else {
        panic!("moved: {change:?}");
    };
    assert_eq!(moved_from.as_deref(), Some("/orders"));
}

#[test]
fn servers_are_relative_to_where_the_description_is() {
    let base = |servers: &str| {
        let text = first().replacen("\"paths\"", &format!("{servers}\"paths\""), 1);
        let options = Options {
            address: Some("http://localhost:8000/docs/openapi.json".into()),
            ..Options::default()
        };
        let import = import::read(&text, &options).unwrap();
        assert!(import.report.is_empty(), "{}", import.report.to_text());
        import.environments[0].variables[0].value.clone()
    };
    assert_eq!(base(""), "http://localhost:8000");
    assert_eq!(
        base(r#""servers":[{"url":"/api/v1"}],"#),
        "http://localhost:8000/api/v1"
    );
    assert_eq!(
        base(r#""servers":[{"url":"https://shop.test"}],"#),
        "https://shop.test"
    );
}

/// Answers one request with `status` and `body`, and gives what was asked.
fn answer(status: &'static str, body: String) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let served = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut asked = Vec::new();
        let mut buffer = [0; 1024];
        while !asked.ends_with(b"\r\n\r\n") {
            let n = stream.read(&mut buffer).unwrap();
            assert!(n > 0);
            asked.extend_from_slice(&buffer[..n]);
        }
        write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        String::from_utf8(asked).unwrap()
    });
    (url, served)
}

async fn fetched(status: &'static str, body: &str) -> (Result<String, String>, String) {
    let (url, served) = answer(status, body.to_owned());
    let url = Variables::new().resolve(&format!("{url}/openapi.json"));
    let result = fetch(&Client::without_system_roots(), &url).await;
    (result, served.join().unwrap())
}

#[tokio::test]
async fn fetching_gives_a_description_or_says_why_not() {
    let (text, asked) = fetched("200 OK", &first()).await;
    assert_eq!(text, Ok(first()));
    assert!(asked.starts_with("GET /openapi.json HTTP/1.1"), "{asked}");
    for (status, body, said) in [
        ("404 Not Found", "{}", "answered 404 Not Found"),
        ("200 OK", "<!doctype html>", "is a web page"),
        ("200 OK", "{\"id\": 1}", "isn't"),
    ] {
        let (result, _) = fetched(status, body).await;
        let why = result.unwrap_err();
        assert!(why.contains(said), "{why}");
        assert!(why.contains("/openapi.json"), "{why}");
    }
}
