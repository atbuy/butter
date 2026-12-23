//! OpenCollection collections: read, edited in place, created and converted.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{
    Collection, EnvironmentFile, Format, Node, RequestFile, SettingsFile, write_request,
};
use butter_core::model::{Auth, KeyValue, Request};
use butter_core::secrets::MemoryStore;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/collections")
        .join(name)
}

/// Copies a fixture collection into a temporary folder, so tests can change it.
fn copy_of(name: &str) -> (tempfile::TempDir, PathBuf) {
    fn copy(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let to = dst.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to);
            } else {
                fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(name);
    copy(&fixture(name), &root);
    (dir, root)
}

/// The lines removed and added between two texts.
fn diff(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (
        a[prefix..a.len() - suffix]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        b[prefix..b.len() - suffix]
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    )
}

/// Every request with its path, without the extension, in tree order.
fn requests(collection: &Collection) -> Vec<(String, Request)> {
    collection
        .requests()
        .into_iter()
        .map(|(_, entry)| {
            (
                entry.path.with_extension("").to_string_lossy().into_owned(),
                entry.request.clone(),
            )
        })
        .collect()
}

fn folders(items: &[Node], out: &mut Vec<(String, String, Option<u32>)>) {
    for item in items {
        if let Node::Folder(folder) = item {
            out.push((
                folder.path.to_string_lossy().into_owned(),
                folder.name.clone(),
                folder.seq,
            ));
            folders(&folder.items, out);
        }
    }
}

/// What a collection holds, for comparing two of them.
#[derive(Debug, PartialEq)]
struct Contents {
    name: String,
    defaults: butter_core::model::Defaults,
    folders: Vec<(String, String, Option<u32>, butter_core::model::Defaults)>,
    requests: Vec<(String, Request)>,
    environments: Vec<butter_core::model::Environment>,
}

fn contents(collection: &Collection) -> Contents {
    let mut f = Vec::new();
    folders(&collection.items, &mut f);
    Contents {
        name: collection.name.clone(),
        defaults: collection.defaults.clone(),
        folders: f
            .into_iter()
            .map(|(path, name, seq)| {
                let defaults = match collection.find(Path::new(&path)) {
                    Some(Node::Folder(folder)) => folder.defaults.clone(),
                    _ => unreachable!(),
                };
                (path, name, seq, defaults)
            })
            .collect(),
        requests: requests(collection),
        environments: collection.environments.clone(),
    }
}

#[test]
fn reads_the_same_collection_as_its_bru_twin() {
    let yaml = Collection::open(fixture("shop-opencollection")).unwrap();
    let bru = Collection::open(fixture("shop")).unwrap();
    assert_eq!(yaml.format, Format::OpenCollection);
    assert_eq!(yaml.problems, vec![]);

    let mut yaml_contents = contents(&yaml);
    // The YAML login request also has its settings written out.
    let login = &mut yaml_contents.requests[0].1;
    assert_eq!(
        login.settings,
        vec![
            KeyValue::new("encodeUrl", "true"),
            KeyValue::new("timeout", "0"),
            KeyValue::new("followRedirects", "true"),
            KeyValue::new("maxRedirects", "5"),
        ]
    );
    login.settings.clear();
    assert_eq!(yaml_contents, contents(&bru));
}

#[test]
fn a_changed_value_is_a_one_line_change() {
    let (_dir, root) = copy_of("shop-opencollection");
    let path = root.join("orders/list-orders.yml");
    let before = fs::read_to_string(&path).unwrap();
    let mut file = RequestFile::open(&path).unwrap();
    let mut request = file.request();
    request.query[0].value = "closed".to_owned();
    request.url = "{{baseUrl}}/orders?status=closed".to_owned();
    file.set_request(&request);
    file.save().unwrap();
    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(
        diff(&before, &after),
        (
            vec![
                "  url: \"{{baseUrl}}/orders?status=open\"".to_owned(),
                "  params:".to_owned(),
                "    - name: status".to_owned(),
                "      value: open".to_owned(),
            ],
            vec![
                "  url: \"{{baseUrl}}/orders?status=closed\"".to_owned(),
                "  params:".to_owned(),
                "    - name: status".to_owned(),
                "      value: closed".to_owned(),
            ]
        )
    );
    // Reading it back gives the request as edited.
    assert_eq!(RequestFile::open(&path).unwrap().request(), request);
}

#[test]
fn new_parts_go_where_the_format_puts_them() {
    let (_dir, root) = copy_of("shop-opencollection");
    let path = root.join("orders/create-order.yml");
    let mut file = RequestFile::open(&path).unwrap();
    let mut request = file.request();
    request
        .headers
        .push(KeyValue::new("Idempotency-Key", "{{$uuid}}"));
    request.tests = Some("test(\"created\", () => expect(res.status).to.equal(201));".to_owned());
    request.docs = Some("Places an order.".to_owned());
    file.set_request(&request);
    file.save().unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "\
info:
  name: Create order
  type: http
  seq: 2

http:
  method: POST
  url: \"{{baseUrl}}/orders\"
  headers:
    - name: Idempotency-Key
      value: \"{{$uuid}}\"
  body:
    type: json
    data: |-
      {
        \"sku\": \"TPS-001\",
        \"qty\": 3
      }
  auth: inherit

runtime:
  scripts:
    - type: tests
      code: test(\"created\", () => expect(res.status).to.equal(201));

docs: Places an order.
"
    );
    assert_eq!(RequestFile::open(&path).unwrap().request(), request);
}

#[test]
fn auth_changes_in_place() {
    let (_dir, root) = copy_of("shop-opencollection");
    let path = root.join("health.yml");
    let mut file = RequestFile::open(&path).unwrap();
    let mut request = file.request();
    request.auth = Auth::Bearer {
        token: "{{token}}".to_owned(),
    };
    file.set_request(&request);
    file.save().unwrap();
    assert!(fs::read_to_string(&path).unwrap().ends_with(
        "  url: \"{{baseUrl}}/health\"\n  auth:\n    type: bearer\n    token: \"{{token}}\"\n"
    ));
    request.auth = Auth::Inherit;
    file.set_request(&request);
    file.save().unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .ends_with("  url: \"{{baseUrl}}/health\"\n  auth: inherit\n")
    );
}

#[test]
fn settings_of_folders_and_the_collection_are_edited_in_place() {
    let (_dir, root) = copy_of("shop-opencollection");
    let collection = Collection::open(&root).unwrap();

    let folder = root.join("orders/folder.yml");
    let before = fs::read_to_string(&folder).unwrap();
    let mut settings = SettingsFile::open(&collection, Path::new("orders")).unwrap();
    let mut defaults = settings.defaults();
    defaults.headers[0].value = "fulfilment".to_owned();
    settings.set_defaults(&defaults);
    settings.save().unwrap();
    assert_eq!(
        diff(&before, &fs::read_to_string(&folder).unwrap()),
        (
            vec!["      value: orders".to_owned()],
            vec!["      value: fulfilment".to_owned()]
        )
    );

    let file = root.join("opencollection.yml");
    let before = fs::read_to_string(&file).unwrap();
    let mut settings = SettingsFile::open(&collection, Path::new("")).unwrap();
    let mut defaults = settings.defaults();
    defaults.script_pre_request = Some("req.setHeader(\"X-Trace\", \"1\");".to_owned());
    settings.set_defaults(&defaults);
    settings.save().unwrap();
    let (removed, added) = diff(&before, &fs::read_to_string(&file).unwrap());
    assert_eq!(removed, Vec::<String>::new());
    assert_eq!(
        added,
        vec![
            "  scripts:",
            "    - type: before-request",
            "      code: req.setHeader(\"X-Trace\", \"1\");",
        ]
    );
    assert_eq!(Collection::open(&root).unwrap().defaults, defaults);
}

#[test]
fn a_folder_without_settings_gets_a_file_naming_it() {
    let (_dir, root) = copy_of("shop-opencollection");
    let collection = Collection::open(&root).unwrap();
    let mut settings = SettingsFile::open(&collection, Path::new("orders/fulfilment")).unwrap();
    let mut defaults = settings.defaults();
    defaults.headers.push(KeyValue::new("X-Warehouse", "north"));
    settings.set_defaults(&defaults);
    settings.save().unwrap();
    assert_eq!(
        fs::read_to_string(root.join("orders/fulfilment/folder.yml")).unwrap(),
        "\
info:
  name: fulfilment
  type: folder

request:
  headers:
    - name: X-Warehouse
      value: north
"
    );
}

#[test]
fn secrets_stay_out_of_environment_files() {
    let (_dir, root) = copy_of("shop-opencollection");
    let path = root.join("environments/Staging.yml");
    let mut file = EnvironmentFile::open(&path).unwrap();
    let mut env = file.environment();
    let username = env
        .variables
        .iter_mut()
        .find(|v| v.name == "username")
        .unwrap();
    username.secret = true;
    file.set_environment(&env);
    file.save().unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("  - secret: true\n    name: username\n"),
        "{text}"
    );
    assert!(!text.contains("value: ada"), "{text}");

    // A secret's value written in the file by hand goes on the next save.
    fs::write(
        &path,
        "name: Staging\nvariables:\n  - secret: true\n    name: password\n    value: hunter2\n",
    )
    .unwrap();
    let mut file = EnvironmentFile::open(&path).unwrap();
    let env = file.environment();
    file.set_environment(&env);
    file.save().unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "name: Staging\nvariables:\n  - secret: true\n    name: password\n"
    );
}

#[test]
fn new_collections_requests_folders_and_environments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("api");
    Collection::create(&root, "Payments API", Format::OpenCollection).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("opencollection.yml")).unwrap(),
        "opencollection: 1.0.0\n\ninfo:\n  name: Payments API\n"
    );
    let collection = Collection::open(&root).unwrap();
    assert_eq!(collection.format, Format::OpenCollection);
    assert_eq!(collection.name, "Payments API");

    let request = collection.create_request(Path::new(""), "Refund").unwrap();
    assert_eq!(request, Path::new("refund.yml"));
    assert_eq!(
        fs::read_to_string(root.join(&request)).unwrap(),
        "info:\n  name: Refund\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: \"\"\n  auth: inherit\n"
    );
    let folder = collection.create_folder(Path::new(""), "Cards").unwrap();
    let env = collection.create_environment("Live").unwrap();

    let collection = Collection::open(&root).unwrap();
    assert_eq!(collection.problems, vec![]);
    assert_eq!(collection.requests()[0].1.request.name, "Refund");
    assert!(matches!(collection.find(&folder), Some(Node::Folder(_))));
    assert_eq!(collection.environments[0].name, env);
    assert_eq!(
        fs::read_to_string(root.join("environments/Live.yml")).unwrap(),
        "name: Live\n"
    );
}

#[test]
fn what_butter_cant_open_is_named_and_kept() {
    let (_dir, root) = copy_of("shop-opencollection");
    fs::write(
        root.join("stream.yml"),
        "info:\n  name: Stream\n  type: grpc\n\ngrpc:\n  url: localhost:50051\n",
    )
    .unwrap();
    fs::write(
        root.join("docker-compose.yml"),
        "services:\n  api:\n    image: shop\n",
    )
    .unwrap();
    fs::write(
        root.join("shared.yml"),
        "info: &info\n  name: Shared\n  type: http\nhttp:\n  method: GET\n  url: x\n",
    )
    .unwrap();
    let collection = Collection::open(&root).unwrap();
    let messages: Vec<String> = collection
        .problems
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        messages,
        ["stream.yml: is a gRPC request, which Butter can't open yet; it is left as it is"]
    );
    // The file with an anchor is read in full, but marked read-only.
    let read_only: Vec<String> = collection
        .read_only
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        read_only,
        ["shared.yml: line 1: anchors (`&name`) can't be edited"]
    );
    let shared = collection
        .requests()
        .into_iter()
        .map(|(_, entry)| entry)
        .find(|entry| entry.request.name == "Shared")
        .unwrap();
    assert_eq!(
        shared.read_only.as_deref(),
        Some("line 1: anchors (`&name`) can't be edited")
    );
    assert_eq!(shared.request.url, "x");
    // Editing it is refused when saving or merging, and the file is left
    // alone.
    let mut file = RequestFile::open(root.join("shared.yml")).unwrap();
    assert!(file.read_only().is_some());
    file.set_url("y");
    let err = file.save().unwrap_err().to_string();
    assert!(
        err.ends_with("can't be changed safely: line 1: anchors (`&name`) can't be edited"),
        "{err}"
    );
    let text = fs::read_to_string(root.join("shared.yml")).unwrap();
    let mut edited = shared.request.clone();
    edited.url = "y".to_owned();
    assert!(write_request(Path::new("shared.yml"), &text, &edited).is_err());
    // Read-only files don't stop a conversion, which writes them anew.
    fs::remove_file(root.join("stream.yml")).unwrap();
    let collection = Collection::open(&root).unwrap();
    let plan = collection.convert(Format::Butter, None);
    assert!(plan.is_ok(), "{:?}", plan.err().map(|e| e.to_string()));
    assert!(
        fs::read_to_string(root.join("shared.yml"))
            .unwrap()
            .contains("url: x")
    );
}

#[test]
fn a_newer_major_version_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("opencollection.yml"),
        "opencollection: 2.0.0\ninfo:\n  name: Future\n",
    )
    .unwrap();
    let err = Collection::open(dir.path()).unwrap_err().to_string();
    assert!(err.contains("OpenCollection 2.0.0"), "{err}");
}

fn convert(root: &Path, to: Format) -> butter_core::collection::Conversion {
    let collection = Collection::open(root).unwrap();
    let plan = collection.convert(to, None).unwrap();
    let store = MemoryStore::default();
    plan.apply(&store, &store).unwrap();
    plan
}

#[test]
fn converts_to_butter_and_back_without_losing_anything() {
    let (_dir, root) = copy_of("shop-opencollection");
    let before = contents(&Collection::open(&root).unwrap());
    let plan = convert(&root, Format::Butter);
    assert!(plan.report.is_complete(), "{:?}", plan.report.notes());
    let converted = Collection::open(&root).unwrap();
    assert_eq!(converted.format, Format::Butter);
    assert_eq!(contents(&converted), before);

    let plan = convert(&root, Format::OpenCollection);
    assert!(plan.report.is_complete(), "{:?}", plan.report.notes());
    let back = Collection::open(&root).unwrap();
    assert_eq!(back.format, Format::OpenCollection);
    assert_eq!(back.problems, vec![]);
    assert_eq!(contents(&back), before);
}

#[test]
fn converts_from_bru_without_losing_anything() {
    let (_dir, root) = copy_of("shop");
    let before = contents(&Collection::open(&root).unwrap());
    let plan = convert(&root, Format::OpenCollection);
    assert!(plan.report.is_complete(), "{:?}", plan.report.notes());
    let converted = Collection::open(&root).unwrap();
    assert_eq!(converted.format, Format::OpenCollection);
    assert_eq!(converted.problems, vec![]);
    assert_eq!(contents(&converted), before);
    // Files the collection ignores are left as they are.
    assert!(root.join("node_modules/pkg/ignored.bru").exists());
    assert!(!root.join("bruno.json").exists());
}

#[test]
fn what_the_format_holds_beyond_butter_is_reported_when_converting() {
    let (_dir, root) = copy_of("shop-opencollection");
    let path = root.join("health.yml");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("\nexamples:\n  - name: OK\n");
    text = text.replace("  method: GET\n", "  method: GET # always\n");
    fs::write(&path, text).unwrap();
    let collection = Collection::open(&root).unwrap();
    let plan = collection.convert(Format::Butter, None).unwrap();
    let notes: Vec<String> = plan
        .report
        .notes()
        .iter()
        .map(|n| format!("{} [{}]", n.message, n.places.join(", ")))
        .collect();
    assert!(
        notes.iter().any(|n| n
            .contains("Settings Butter doesn't read aren't carried over: examples.")
            && n.contains("health.yml")),
        "{notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("Comments aren't carried over.")),
        "{notes:?}"
    );
}
