//! Butter's own `.butter` format: reading, lossless editing and writing.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::butter::{TomlFile, write};
use butter_core::collection::{Collection, Format, Node, OpenError, RequestFile};
use butter_core::model::{Body, Method, Request};
use proptest::prelude::*;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/collections")
        .join(name)
}

/// Every request as `(folder names, request)`, so two collections can be
/// compared whatever their file names.
fn requests(collection: &Collection) -> Vec<(Vec<String>, Request)> {
    collection
        .requests()
        .into_iter()
        .map(|(folders, entry)| {
            let names = folders.iter().map(|f| f.name.clone()).collect();
            (names, entry.request.clone())
        })
        .collect()
}

/// Every `.butter` file under `dir`.
fn butter_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(butter_files(&path));
        } else if path.extension().is_some_and(|e| e == "butter") {
            out.push(path);
        }
    }
    out.sort();
    out
}

#[test]
fn both_formats_load_to_the_same_collection() {
    let butter = Collection::open(fixture("shop-butter")).unwrap();
    let bru = Collection::open(fixture("shop")).unwrap();
    assert_eq!(butter.format, Format::Butter);
    assert_eq!(bru.format, Format::Bru);
    assert!(butter.problems.is_empty(), "{:?}", butter.problems);

    assert_eq!(butter.name, bru.name);
    assert_eq!(butter.defaults, bru.defaults);
    assert_eq!(butter.environments, bru.environments);
    assert_eq!(requests(&butter), requests(&bru));

    let folders = |c: &Collection| -> Vec<_> {
        c.items
            .iter()
            .filter_map(|n| match n {
                Node::Folder(f) => Some((f.name.clone(), f.seq, f.defaults.clone())),
                Node::Request(_) => None,
            })
            .collect()
    };
    assert_eq!(folders(&butter), folders(&bru));
}

#[test]
fn every_fixture_file_round_trips_exactly() {
    for path in butter_files(&fixture("shop-butter")) {
        if path.ends_with("node_modules/pkg/ignored.butter") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap();
        let file = TomlFile::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(file.to_string(), text, "{}", path.display());

        let crlf = text.replace('\n', "\r\n");
        assert_eq!(TomlFile::parse(&crlf).unwrap().to_string(), crlf);

        let unterminated = text.trim_end_matches('\n');
        assert_eq!(
            TomlFile::parse(unterminated).unwrap().to_string(),
            unterminated
        );
    }
}

#[test]
fn edits_keep_comments_line_endings_and_untouched_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("list-orders.butter");
    let before = fs::read_to_string(fixture("shop-butter").join("orders/list-orders.butter"))
        .unwrap()
        .replace('\n', "\r\n");
    fs::write(&path, &before).unwrap();

    let mut file = RequestFile::open(&path).unwrap();
    assert!(!file.is_modified());
    file.set_url("{{baseUrl}}/orders?status=closed");
    file.set_method(Method::Post);
    file.set_name("List closed orders");
    file.set_seq(4);
    assert!(file.is_modified());
    file.save().unwrap();

    let after = fs::read_to_string(&path).unwrap();
    let changed: Vec<_> = before
        .split("\r\n")
        .zip(after.split("\r\n"))
        .filter(|(a, b)| a != b)
        .map(|(_, b)| b)
        .collect();
    assert_eq!(
        changed,
        [
            "name = \"List closed orders\"",
            "order = 4",
            "method = \"POST\"",
            "url = \"{{baseUrl}}/orders?status=closed\"",
        ]
    );
    assert_eq!(before.lines().count(), after.lines().count());
    assert!(after.starts_with("# Open orders, newest first.\r\n"));
    assert!(
        !after.replace("\r\n", "").contains('\n'),
        "a bare LF crept in"
    );

    let reloaded = RequestFile::open(&path).unwrap().request();
    assert_eq!(reloaded.method, Some(Method::Post));
    assert_eq!(reloaded.name, "List closed orders");
    assert_eq!(reloaded.seq, Some(4));
}

/// Writes a whole collection in the canonical layout from a loaded one.
fn write_collection(from: &Collection, to: &Path) {
    fn items(nodes: &[Node], dir: &Path) {
        for node in nodes {
            match node {
                Node::Folder(folder) => {
                    let sub = dir.join(folder.path.file_name().unwrap());
                    fs::create_dir_all(&sub).unwrap();
                    let text = write::folder(&folder.name, folder.seq, &folder.defaults);
                    fs::write(sub.join("folder.butter"), text).unwrap();
                    items(&folder.items, &sub);
                }
                Node::Request(entry) => {
                    let name = entry.path.with_extension("butter");
                    let text = write::request(&entry.request);
                    fs::write(dir.join(name.file_name().unwrap()), text).unwrap();
                }
            }
        }
    }
    fs::write(
        to.join("collection.butter"),
        write::collection(&from.name, &from.defaults),
    )
    .unwrap();
    items(&from.items, to);
    fs::create_dir_all(to.join("environments")).unwrap();
    for env in &from.environments {
        let path = to.join("environments").join(format!("{}.butter", env.name));
        fs::write(path, write::environment(env)).unwrap();
    }
}

#[test]
fn written_collections_load_back_the_same() {
    let bru = Collection::open(fixture("shop")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_collection(&bru, dir.path());
    let written = Collection::open(dir.path()).unwrap();
    assert!(written.problems.is_empty(), "{:?}", written.problems);

    assert_eq!(written.name, bru.name);
    assert_eq!(written.defaults, bru.defaults);
    assert_eq!(written.environments, bru.environments);
    assert_eq!(requests(&written), requests(&bru));
}

#[test]
fn the_canonical_layout_matches_the_hand_written_fixture() {
    let collection = Collection::open(fixture("shop-butter")).unwrap();
    let (_, entry) = collection
        .requests()
        .into_iter()
        .find(|(_, e)| e.request.name == "Mark as shipped")
        .unwrap();
    let expected =
        fs::read_to_string(fixture("shop-butter").join("orders/fulfilment/mark-shipped.butter"))
            .unwrap();
    assert_eq!(write::request(&entry.request), expected);
}

#[test]
fn environments_never_hold_secret_values() {
    let bru = Collection::open(fixture("shop")).unwrap();
    let mut staging = bru.environment("staging").unwrap().clone();
    let password = staging
        .variables
        .iter_mut()
        .find(|v| v.name == "password")
        .unwrap();
    password.value = "hunter2".to_owned();
    let text = write::environment(&staging);
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.ends_with("secrets = [\"password\"]\n"), "{text}");
}

#[test]
fn scripts_are_read_from_files_next_to_the_request() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("collection.butter"), "format = 1\n").unwrap();
    fs::write(dir.path().join("collection.pre.js"), "setup();\n").unwrap();
    fs::write(
        dir.path().join("ping.butter"),
        "method = \"GET\"\nurl = \"http://x\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("ping.post.js"), "check(res);\n").unwrap();
    fs::write(dir.path().join("ping.test.js"), "test('ok');\n").unwrap();

    let collection = Collection::open(dir.path()).unwrap();
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
    assert_eq!(
        collection.defaults.script_pre_request.as_deref(),
        Some("setup();\n")
    );
    let (_, ping) = collection.requests()[0];
    assert_eq!(ping.request.name, "ping");
    assert_eq!(ping.request.script_pre_request, None);
    assert_eq!(
        ping.request.script_post_response.as_deref(),
        Some("check(res);\n")
    );
    assert_eq!(ping.request.tests.as_deref(), Some("test('ok');\n"));
}

#[test]
fn problems_name_the_file_and_line() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("collection.butter"), "format = 1\n").unwrap();
    fs::write(
        dir.path().join("broken.butter"),
        "method = \"GET\"\nurl = \"http://x\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("typed.butter"),
        "method = \"GET\"\nurl = 5\n\nheaders = [\n  { name = \"A\", value = \"1\" },\n  \"B: 2\",\n]\norder = -1\n",
    )
    .unwrap();
    fs::write(dir.path().join("no-method.butter"), "url = \"http://x\"\n").unwrap();
    fs::write(
        dir.path().join("bad-method.butter"),
        "method = \"FETCH\"\nurl = \"http://x\"\n",
    )
    .unwrap();

    let collection = Collection::open(dir.path()).unwrap();
    let mut problems: Vec<String> = collection
        .problems
        .iter()
        .map(ToString::to_string)
        .collect();
    problems.sort();
    assert_eq!(problems.len(), 6, "{problems:#?}");
    assert!(
        problems[0].starts_with("bad-method.butter:1: "),
        "{}",
        problems[0]
    );
    assert!(
        problems[1].starts_with("broken.butter:2: not valid TOML: "),
        "{}",
        problems[1]
    );
    assert_eq!(
        problems[2],
        "no-method.butter: has no method, such as `method = \"GET\"`"
    );
    assert_eq!(problems[3], "typed.butter:2: `url` must be text");
    assert!(
        problems[4].starts_with("typed.butter:6: each entry of `headers` must be a table"),
        "{}",
        problems[4]
    );
    assert_eq!(
        problems[5],
        "typed.butter:8: `order` must be a whole number, 0 or more"
    );

    // A file with a problem still loads what it can.
    let typed = collection
        .requests()
        .into_iter()
        .find(|(_, e)| e.request.name == "typed")
        .unwrap()
        .1;
    assert_eq!(typed.request.headers.len(), 1);
}

#[test]
fn newer_formats_and_broken_collection_files_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("collection.butter");
    fs::write(&marker, "format = 2\n").unwrap();
    let err = Collection::open(dir.path()).unwrap_err();
    assert!(matches!(err, OpenError::Config { .. }));
    assert!(
        err.to_string().contains("needs a newer version of Butter"),
        "{err}"
    );

    fs::write(&marker, "name = \n").unwrap();
    let err = Collection::open(dir.path()).unwrap_err();
    assert!(err.to_string().contains("line 1: not valid TOML"), "{err}");
}

#[test]
fn finds_a_butter_collection_from_inside_it() {
    let root = fixture("shop-butter");
    let file = root.join("orders/fulfilment/mark-shipped.butter");
    assert_eq!(Collection::find_root(&file), Some(root.clone()));
    assert_eq!(Collection::find_root(&root), Some(root));
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        "[ -~\n\t]{0,40}",
        Just("'''".to_owned()),
        Just("a'''b\n\"\"\"c\\".to_owned()),
        Just("\n".to_owned()),
        Just("ends with newline\n".to_owned()),
    ]
}

#[test]
fn a_stray_carriage_return_is_refused_not_dropped() {
    for text in ["\r\r\n", "name = \"a\"\r\n\r\r\n", "a = 1\r\r\nb = 2\r\r\n"] {
        assert!(TomlFile::parse(text).is_err(), "{text:?}");
    }
    let error = TomlFile::parse("a = 1\r\nb = 2\r\r\n").unwrap_err();
    assert_eq!(error.line(), 2, "{error}");
    // Windows line endings alone are kept as they are.
    let text = "a = 1\r\nb = 2\r\n";
    assert_eq!(TomlFile::parse(text).unwrap().to_string(), text);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn written_requests_read_back_the_same(
        name in "[^\u{0}]{1,20}".prop_filter("not blank", |s| !s.trim().is_empty()),
        url in text(),
        header in text(),
        body in text(),
        docs in text(),
    ) {
        let request = Request {
            name,
            method: Some(Method::Post),
            url,
            headers: vec![butter_core::model::KeyValue::new("X-Test", header)],
            body: Body::Text(body),
            docs: Some(docs).filter(|d| !d.is_empty()),
            ..Request::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.butter");
        fs::write(&path, write::request(&request)).unwrap();
        let read = RequestFile::open(&path).unwrap().request();
        prop_assert_eq!(read, request);
    }

    #[test]
    fn parsed_text_round_trips(text in "[ -~\n\r\t]{0,200}") {
        if let Ok(file) = TomlFile::parse(&text) {
            prop_assert_eq!(file.to_string(), text);
        }
    }
}
