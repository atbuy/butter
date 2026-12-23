//! Loading a whole collection folder.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Node, OpenError, RequestFile};
use butter_core::model::{ApiKeyPlacement, Auth, Body, Method, PartValue, RequestKind};

fn shop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/collections/shop")
}

/// Copies a fixture collection into a temporary folder, so tests can change it.
fn copy_of(src: &Path) -> tempfile::TempDir {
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
    copy(src, dir.path());
    dir
}

/// The tree as indented lines: folders in brackets, requests by name.
fn outline(items: &[Node], depth: usize, out: &mut Vec<String>) {
    for item in items {
        let pad = "  ".repeat(depth);
        match item {
            Node::Folder(f) => {
                out.push(format!("{pad}[{}]", f.name));
                outline(&f.items, depth + 1, out);
            }
            Node::Request(r) => out.push(format!("{pad}{}", r.request.name)),
        }
    }
}

#[test]
fn loads_the_tree_in_display_order() {
    let collection = Collection::open(shop()).unwrap();
    assert_eq!(collection.name, "Shop API");
    let mut lines = Vec::new();
    outline(&collection.items, 0, &mut lines);
    assert_eq!(
        lines,
        [
            "[Authentication]",
            "  Log in",
            "[Orders]",
            "  [fulfilment]",
            "    Mark as shipped",
            "  List orders",
            "  Create order",
            "Health check",
        ]
    );
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
}

#[test]
fn skips_ignored_folders_settings_files_and_other_files() {
    let collection = Collection::open(shop()).unwrap();
    let paths: Vec<_> = collection
        .requests()
        .iter()
        .map(|(_, r)| r.path.to_string_lossy().replace('\\', "/"))
        .collect();
    assert_eq!(
        paths,
        [
            "auth/login.bru",
            "orders/fulfilment/mark-shipped.bru",
            "orders/list-orders.bru",
            "orders/create-order.bru",
            "health.bru",
        ]
    );
}

#[test]
fn requests_know_their_folders() {
    let collection = Collection::open(shop()).unwrap();
    let (folders, entry) = collection
        .requests()
        .into_iter()
        .find(|(_, r)| r.request.name == "Mark as shipped")
        .unwrap();
    let names: Vec<_> = folders.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Orders", "fulfilment"]);
    assert_eq!(entry.request.method, Some(Method::Patch));
}

#[test]
fn reads_collection_and_folder_settings() {
    let collection = Collection::open(shop()).unwrap();
    assert_eq!(
        collection.defaults.auth,
        Auth::Basic {
            username: "{{username}}".into(),
            password: "{{password}}".into()
        }
    );
    assert_eq!(collection.defaults.headers[0].name, "Accept");
    assert_eq!(
        collection.defaults.docs.as_deref(),
        Some("The shop's public API.")
    );

    let Node::Folder(orders) = &collection.items[1] else {
        panic!("expected the Orders folder");
    };
    assert_eq!(orders.path, Path::new("orders"));
    assert_eq!(
        orders.defaults.auth,
        Auth::Bearer {
            token: "{{token}}".into()
        }
    );
    let Node::Folder(fulfilment) = &orders.items[0] else {
        panic!("expected the fulfilment folder");
    };
    assert_eq!(fulfilment.defaults.auth, Auth::Inherit);
}

#[test]
fn reads_request_details() {
    let collection = Collection::open(shop()).unwrap();
    let find = |name: &str| {
        collection
            .requests()
            .into_iter()
            .find(|(_, r)| r.request.name == name)
            .map(|(_, r)| r.request.clone())
            .unwrap()
    };

    let list = find("List orders");
    assert_eq!(list.kind, RequestKind::Http);
    assert_eq!(list.url, "{{baseUrl}}/orders?status=open");
    assert_eq!(list.auth, Auth::Inherit);
    assert_eq!(list.query.len(), 2);
    assert!(!list.query[1].enabled);
    assert_eq!(list.assertions[0].name, "res.status");
    assert_eq!(list.assertions[0].value, "eq 200");

    let create = find("Create order");
    assert_eq!(create.method, Some(Method::Post));
    assert_eq!(
        create.body,
        Body::Json("{\n  \"sku\": \"TPS-001\",\n  \"qty\": 3\n}".into())
    );

    let login = find("Log in");
    let Body::Form(fields) = &login.body else {
        panic!("expected a form body, got {:?}", login.body);
    };
    assert_eq!(fields[0].value, "{{username}}");
    assert_eq!(login.vars_post_response[0].name, "token");

    let shipped = find("Mark as shipped");
    let Body::Multipart(parts) = &shipped.body else {
        panic!("expected a multipart body");
    };
    assert_eq!(
        parts[0].value,
        PartValue::Files(vec![PathBuf::from("labels/1043.pdf")])
    );
    assert_eq!(parts[0].content_type.as_deref(), Some("application/pdf"));
    assert_eq!(
        parts[1].value,
        PartValue::Files(vec![PathBuf::from("a.jpg"), PathBuf::from("b.jpg")])
    );
    assert_eq!(parts[2].value, PartValue::Text("Left at the door".into()));
}

#[test]
fn reads_environments_and_secrets() {
    let collection = Collection::open(shop()).unwrap();
    let names: Vec<_> = collection
        .environments
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(names, ["local", "Staging"]);

    let staging = collection.environment("staging").unwrap();
    assert_eq!(
        staging.get("baseUrl"),
        Some("https://api.staging.example.com")
    );
    assert_eq!(staging.get("debug"), None);
    let password = staging
        .variables
        .iter()
        .find(|v| v.name == "password")
        .unwrap();
    assert!(password.secret);
    assert_eq!(password.value, "");

    let local = collection.environment("local").unwrap();
    assert!(local.variables.iter().all(|v| !v.secret));
}

#[test]
fn broken_files_are_reported_without_stopping_the_load() {
    let dir = copy_of(&shop());
    fs::write(
        dir.path().join("orders/broken.bru"),
        "meta {\n  name: Broken\n}\n\npost {\n  url: x\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("no-method.bru"),
        "meta {\n  name: Nothing\n}\n",
    )
    .unwrap();

    let collection = Collection::open(dir.path()).unwrap();
    let problems: Vec<_> = collection
        .problems
        .iter()
        .map(|p| p.to_string().replace('\\', "/"))
        .collect();
    assert_eq!(
        problems,
        [
            "no-method.bru: has no method block, such as `get { … }` or `post { … }`",
            "orders/broken.bru:5: block `post` is never closed: add a line with `}` after it",
        ]
    );
    assert_eq!(
        collection.requests().len(),
        6,
        "the other requests still load"
    );
}

#[test]
fn opening_a_folder_that_is_not_a_collection_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let err = Collection::open(dir.path()).unwrap_err();
    assert!(matches!(err, OpenError::NotACollection { .. }));
    assert!(
        err.to_string()
            .ends_with("has no collection.butter, bruno.json or opencollection.yml file"),
        "{err}"
    );

    fs::write(dir.path().join("bruno.json"), "{ not json").unwrap();
    let err = Collection::open(dir.path()).unwrap_err();
    assert!(matches!(err, OpenError::Config { .. }));
}

#[test]
fn a_minimal_collection_uses_folder_name_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bruno.json"), "{}").unwrap();
    fs::create_dir(dir.path().join("plain")).unwrap();
    fs::write(
        dir.path().join("plain/ping.bru"),
        "get {\n  url: https://example.com\n}\n",
    )
    .unwrap();
    let collection = Collection::open(dir.path()).unwrap();
    assert_eq!(
        collection.name,
        dir.path().file_name().unwrap().to_string_lossy()
    );
    let (folders, entry) = &collection.requests()[0];
    assert_eq!(folders[0].name, "plain");
    assert_eq!(folders[0].defaults.auth, Auth::Inherit);
    assert_eq!(entry.request.name, "ping", "falls back to the file name");
    assert_eq!(entry.request.auth, Auth::None);
}

#[test]
fn api_key_placement_is_read() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bruno.json"), "{}").unwrap();
    fs::write(
        dir.path().join("key.bru"),
        "get {\n  url: x\n  auth: apikey\n}\n\nauth:apikey {\n  key: api_key\n  value: {{apiKey}}\n  placement: queryparams\n}\n",
    )
    .unwrap();
    let collection = Collection::open(dir.path()).unwrap();
    assert_eq!(
        collection.requests()[0].1.request.auth,
        Auth::ApiKey {
            key: "api_key".into(),
            value: "{{apiKey}}".into(),
            placement: ApiKeyPlacement::Query
        }
    );
}

#[test]
fn editing_a_request_file_changes_only_the_touched_lines() {
    let dir = copy_of(&shop());
    let path = dir.path().join("orders/list-orders.bru");
    let before = fs::read_to_string(&path).unwrap();

    let mut file = RequestFile::open(&path).unwrap();
    assert!(!file.is_modified());
    file.set_url("{{baseUrl}}/orders?status=closed");
    file.set_method(Method::Post);
    file.set_name("List closed orders");
    assert!(file.is_modified());
    file.save().unwrap();
    assert!(!file.is_modified());

    let after = fs::read_to_string(&path).unwrap();
    let changed: Vec<_> = before
        .lines()
        .zip(after.lines())
        .filter(|(a, b)| a != b)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(
        changed,
        [
            "  name: List closed orders",
            "post {",
            "  url: {{baseUrl}}/orders?status=closed"
        ]
    );
    assert_eq!(before.lines().count(), after.lines().count());

    let leftovers: Vec<_> = fs::read_dir(dir.path().join("orders"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "temporary files were left behind");

    let reloaded = RequestFile::open(&path).unwrap().request();
    assert_eq!(reloaded.method, Some(Method::Post));
    assert_eq!(reloaded.name, "List closed orders");
}

#[test]
fn saving_without_edits_does_not_touch_the_file() {
    let dir = copy_of(&shop());
    let path = dir.path().join("health.bru");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    RequestFile::open(&path).unwrap().save().unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
}

#[test]
fn request_file_errors_name_the_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.bru");
    fs::write(&path, "get {\n").unwrap();
    let err = RequestFile::open(&path).unwrap_err();
    assert!(
        err.to_string()
            .ends_with("bad.bru:1: block `get` is never closed: add a line with `}` after it"),
        "{err}"
    );
}

#[test]
fn finds_the_collection_holding_a_path() {
    let shop =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/collections/shop");
    for inside in [
        "",
        "orders",
        "orders/fulfilment/mark-shipped.bru",
        "health.bru",
    ] {
        assert_eq!(
            Collection::find_root(&shop.join(inside)).as_deref(),
            Some(shop.as_path()),
            "{inside}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(Collection::find_root(dir.path()), None);
}

#[test]
fn a_file_s_folders_are_found_outer_first_even_before_it_exists() {
    let collection = Collection::open(shop()).unwrap();
    let names = |path: &str| -> Vec<String> {
        collection
            .folders_of(Path::new(path))
            .iter()
            .map(|f| f.name.clone())
            .collect()
    };
    let deep = collection
        .requests()
        .into_iter()
        .find(|(folders, _)| folders.len() > 1)
        .map(|(folders, entry)| {
            (
                folders.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
                entry.path.clone(),
            )
        })
        .unwrap();
    assert_eq!(names(&deep.1.to_string_lossy()), deep.0);
    let new_file = deep.1.with_file_name("not-yet-saved.bru");
    assert_eq!(names(&new_file.to_string_lossy()), deep.0);
    assert_eq!(names("top-level.bru"), Vec::<String>::new());
}
