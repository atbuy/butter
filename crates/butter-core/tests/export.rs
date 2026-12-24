//! Exporting collections, and folders of them, to other formats. Every
//! file format is read back with Butter's own importer.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format as FileKind};
use butter_core::export::{self, ExportError, Format, Options};
use butter_core::import::{self, Item, Level, Report, Source};
use butter_core::model::{ApiKeyPlacement, Auth, Body, KeyValue, Method, PartValue};
use butter_core::secrets::{MemoryStore, SecretStore};

/// A copy of the shop collection, in Butter's format.
fn shop(dir: &Path) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let root = dir.join("shop");
    copy(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/collections/shop-butter"),
        &root,
    );
    root
}

fn messages(report: &Report, level: Level) -> Vec<String> {
    report
        .notes()
        .into_iter()
        .filter(|n| n.level == level)
        .map(|n| n.message.clone())
        .collect()
}

fn places(report: &Report, message: &str) -> Vec<String> {
    report
        .notes()
        .into_iter()
        .find(|n| n.message == message)
        .map_or_default(|n| n.places.clone())
}

fn folder<'a>(items: &'a [Item], name: &str) -> &'a [Item] {
    items
        .iter()
        .find_map(|i| match i {
            Item::Folder { name: n, items, .. } if n == name => Some(items.as_slice()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no folder {name}"))
}

fn names(items: &[Item]) -> Vec<&str> {
    items.iter().map(Item::name).collect()
}

#[test]
fn an_openapi_description_reads_back_with_every_request() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let exported = export::export(
        &collection,
        None,
        &Options::new(Format::OpenApi),
        &MemoryStore::new(),
    )
    .unwrap();
    let text = &exported.text;
    assert!(text.starts_with("openapi: 3.1.0\ninfo:\n  title: Shop API\n  version: 1.0.0\n  description: \"The shop's public API.\"\nservers:\n  - url: http://localhost:8080\n    description: local\n  - url: https://api.staging.example.com\n    description: Staging\n"), "{text}");
    assert!(text.contains("\n  \"/orders/{orderId}\":\n    patch:\n      tags:\n        - Orders\n      summary: Mark as shipped\n      parameters:\n        - name: orderId\n          in: path\n          required: true\n"), "{text}");
    assert!(text.contains("\n  securitySchemes:\n    basicAuth:\n      type: http\n      scheme: basic\n    bearerAuth:\n      type: http\n      scheme: bearer\n"), "{text}");
    assert!(text.ends_with("security:\n  - basicAuth: []\n"), "{text}");
    assert_eq!(exported.counts, (5, 3));

    let back = import::read(text, &import::Options::default()).unwrap();
    assert_eq!(back.source, Source::OpenApi { major: 3, minor: 1 });
    assert_eq!(back.counts().0, 5);
    assert_eq!(names(&back.items), ["Authentication", "Orders", "health"]);
    let orders = folder(&back.items, "Orders");
    assert_eq!(
        names(orders),
        ["Mark as shipped", "List orders", "Create order"]
    );
    let Item::Request(login, _) = &folder(&back.items, "Authentication")[0] else {
        panic!()
    };
    assert_eq!(login.method, Some(Method::Post));
    assert_eq!(login.url, "{{baseUrl}}/auth/login");
    assert_eq!(login.auth, Auth::None);
    assert_eq!(
        login.body,
        Body::Form(vec![
            KeyValue::new("username", "{{username}}"),
            KeyValue::new("password", "{{password}}"),
        ])
    );
    let Item::Request(create, _) = &orders[2] else {
        panic!()
    };
    assert!(matches!(&create.body, Body::Json(t) if t.contains("\"sku\": \"TPS-001\"")));
    assert_eq!(
        create.auth,
        Auth::Bearer {
            token: "{{token}}".into()
        }
    );
    assert_eq!(
        back.environments
            .iter()
            .map(|e| (e.name.as_str(), e.get("baseUrl").unwrap()))
            .collect::<Vec<_>>(),
        [
            ("local", "http://localhost:8080"),
            ("Staging", "https://api.staging.example.com")
        ]
    );

    let report = &exported.report;
    let lost = messages(report, Level::Lost);
    assert!(
        lost.contains(
            &"Values captured from the response are left out: the format has no place for them."
                .to_owned()
        ),
        "{lost:?}"
    );
    assert!(
        lost.contains(&"Assertions are left out: the format has no place for them.".to_owned()),
        "{lost:?}"
    );
    assert_eq!(
        places(
            report,
            "Variables set on requests and folders are left out: a description has no place for them."
        ),
        ["Orders", "Orders / List orders"]
    );
    assert!(messages(report, Level::Changed).contains(&"Folders inside folders are flattened: each request is tagged with its top-level folder.".to_owned()));
    assert!(
        messages(report, Level::Skipped).contains(
            &"Credentials are left out: a description gives the kind of auth, not its values."
                .to_owned()
        )
    );
}

#[test]
fn openapi_can_be_written_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let options = Options {
        json: true,
        ..Options::new(Format::OpenApi)
    };
    let exported = export::export(&collection, None, &options, &MemoryStore::new()).unwrap();
    assert!(exported.text.starts_with("{\n  \"openapi\": \"3.1.0\",\n"));
    let back = import::read(&exported.text, &import::Options::default()).unwrap();
    assert_eq!(back.counts().0, 5);
}

#[test]
fn a_collection_file_reads_back_with_inherited_headers_in_each_request() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let exported = export::export(
        &collection,
        None,
        &Options::new(Format::Collection),
        &MemoryStore::new(),
    )
    .unwrap();
    assert!(
        exported
            .text
            .contains("/json/collection/v2.1.0/collection.json\"")
    );
    let back = import::read(&exported.text, &import::Options::default()).unwrap();
    assert_eq!(back.source, Source::Collection { minor: 1 });
    assert_eq!(back.name.as_deref(), Some("Shop API"));
    let defaults = back.defaults.as_ref().unwrap();
    assert_eq!(
        defaults.auth,
        Auth::Basic {
            username: "{{username}}".into(),
            password: "{{password}}".into()
        }
    );
    assert_eq!(
        defaults.vars_pre_request,
        [
            KeyValue::new("apiVersion", "v1"),
            KeyValue::new("pageSize", "50")
        ]
    );
    let orders = folder(&back.items, "Orders");
    let Item::Request(list, _) = &orders[1] else {
        panic!()
    };
    assert_eq!(list.url, "{{baseUrl}}/orders?status=open");
    assert_eq!(
        list.query,
        [
            KeyValue::new("status", "open"),
            KeyValue {
                enabled: false,
                ..KeyValue::new("cursor", "")
            }
        ]
    );
    assert_eq!(
        list.headers,
        [
            KeyValue::new("Accept", "application/json"),
            KeyValue::new("X-Team", "orders")
        ]
    );
    assert_eq!(list.auth, Auth::Inherit);
    let Item::Request(shipped, _) = &folder(orders, "fulfilment")[0] else {
        panic!()
    };
    let Body::Multipart(parts) = &shipped.body else {
        panic!()
    };
    let root = collection.root.to_string_lossy().into_owned();
    assert_eq!(
        parts[1].value,
        PartValue::Files(vec![
            PathBuf::from(format!("{root}/a.jpg")),
            PathBuf::from(format!("{root}/b.jpg"))
        ])
    );
    assert_eq!(parts[0].content_type.as_deref(), Some("application/pdf"));

    // Environments come as files of their own, secret values left out.
    let environments: Vec<&str> = exported
        .environment_files
        .iter()
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(environments, ["local", "Staging"]);
    let staging = import::read(
        &exported.environment_files[1].1,
        &import::Options::default(),
    )
    .unwrap()
    .environments
    .remove(0);
    let password = staging
        .variables
        .iter()
        .find(|v| v.name == "password")
        .unwrap();
    assert!(password.secret && password.value.is_empty());
    assert_eq!(
        places(
            &exported.report,
            "Secret values are left out: their variables are there, empty, to fill in."
        ),
        ["Staging"]
    );
    assert_eq!(exported.secrets, 0);
}

#[test]
fn secret_values_are_written_only_when_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let store = MemoryStore::new();
    store.set("Staging", "password", "s3cret-value").unwrap();
    let without =
        export::export(&collection, None, &Options::new(Format::Workspace), &store).unwrap();
    assert!(!without.text.contains("s3cret-value"));
    let options = Options {
        include_secrets: true,
        ..Options::new(Format::Workspace)
    };
    let with = export::export(&collection, None, &options, &store).unwrap();
    assert!(
        with.text.contains("password: s3cret-value"),
        "{}",
        with.text
    );
    assert_eq!(with.secrets, 1);
    assert!(messages(&with.report, Level::Changed).contains(
        &"Secret values are written into the file as plain text: keep it private.".to_owned()
    ));
}

#[test]
fn a_workspace_export_reads_back_with_its_environments() {
    let dir = tempfile::tempdir().unwrap();
    let root = shop(dir.path());
    Collection::open(&root)
        .unwrap()
        .set_environment_color("Staging", Some("#C77A0F"))
        .unwrap();
    let collection = Collection::open(root).unwrap();
    let exported = export::export(
        &collection,
        None,
        &Options::new(Format::Workspace),
        &MemoryStore::new(),
    )
    .unwrap();
    let text = &exported.text;
    assert!(
        text.starts_with("type: collection.") && text.contains("/5.0\nname: Shop API\n"),
        "{text}"
    );
    assert!(text.contains("url: \"{{ _.baseUrl }}/orders\""), "{text}");
    let back = import::read(text, &import::Options::default()).unwrap();
    assert_eq!(back.source, Source::Workspace { version: 5 });
    assert_eq!(back.counts(), (5, 4));
    // The collection's auth and headers go on a folder holding everything.
    assert_eq!(names(&back.items), ["Shop API"]);
    let Item::Folder {
        defaults, items, ..
    } = &back.items[0]
    else {
        panic!()
    };
    assert_eq!(
        defaults.headers,
        [KeyValue::new("Accept", "application/json")]
    );
    assert!(matches!(defaults.auth, Auth::Basic { .. }));
    assert_eq!(names(items), ["Authentication", "Orders", "Health check"]);
    let orders = folder(items, "Orders");
    let Item::Request(list, _) = &orders[1] else {
        panic!()
    };
    assert_eq!(list.url, "{{baseUrl}}/orders?status=open");
    assert_eq!(list.query.len(), 2);
    let Item::Folder { defaults, .. } = &items[1] else {
        panic!()
    };
    assert_eq!(
        defaults.auth,
        Auth::Bearer {
            token: "{{token}}".into()
        }
    );
    assert_eq!(
        defaults.vars_pre_request,
        [
            KeyValue::new("pageSize", "20"),
            KeyValue::new("ordersUrl", "{{baseUrl}}/{{apiVersion}}/orders")
        ]
    );
    assert_eq!(
        back.defaults.as_ref().unwrap().vars_pre_request,
        [
            KeyValue::new("apiVersion", "v1"),
            KeyValue::new("pageSize", "50")
        ]
    );
    let environments: Vec<&str> = back.environments.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(environments, ["local", "Staging"]);
    assert_eq!(back.environments[0].color, None);
    assert_eq!(back.environments[1].color.as_deref(), Some("#C77A0F"));
    assert_eq!(
        places(
            &exported.report,
            "Turned-off variables are left out: the format can't turn variables off."
        ),
        ["Staging"]
    );
}

#[test]
fn a_folder_goes_out_with_what_it_inherits() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let exported = export::export(
        &collection,
        Some(Path::new("orders")),
        &Options::new(Format::Collection),
        &MemoryStore::new(),
    )
    .unwrap();
    assert_eq!(exported.counts, (3, 1));
    let back = import::read(&exported.text, &import::Options::default()).unwrap();
    assert_eq!(back.name.as_deref(), Some("Orders"));
    let defaults = back.defaults.unwrap();
    assert_eq!(
        defaults.auth,
        Auth::Bearer {
            token: "{{token}}".into()
        }
    );
    assert_eq!(
        defaults.vars_pre_request,
        [
            KeyValue::new("apiVersion", "v1"),
            KeyValue::new("pageSize", "20"),
            KeyValue::new("ordersUrl", "{{baseUrl}}/{{apiVersion}}/orders")
        ]
    );
    assert_eq!(
        names(&back.items),
        ["fulfilment", "List orders", "Create order"]
    );
    let Item::Request(create, _) = &back.items[2] else {
        panic!()
    };
    assert_eq!(
        create.headers,
        [
            KeyValue::new("Accept", "application/json"),
            KeyValue::new("X-Team", "orders")
        ]
    );

    // An absolute path works too; requests and strangers don't.
    let absolute = collection.root.join("orders/fulfilment");
    let exported = export::export(
        &collection,
        Some(&absolute),
        &Options::new(Format::OpenApi),
        &MemoryStore::new(),
    )
    .unwrap();
    assert_eq!(exported.counts, (1, 0));
    let err = |path: &str, format: Format| {
        export::export(
            &collection,
            Some(Path::new(path)),
            &Options::new(format),
            &MemoryStore::new(),
        )
        .unwrap_err()
    };
    assert!(matches!(
        err("health.butter", Format::OpenApi),
        ExportError::NotAFolder(_)
    ));
    assert!(matches!(
        err("nowhere", Format::OpenApi),
        ExportError::NotFound(_)
    ));
    assert!(matches!(
        err("orders", Format::Bru),
        ExportError::NeedsFolder(Format::Bru)
    ));
    assert_eq!(
        err("orders", Format::OpenCollection).to_string(),
        "OpenCollection files are written into a folder"
    );
    assert_eq!(
        err("health.butter", Format::OpenApi).to_string(),
        "health.butter is a request: export the folder it is in, or the whole collection"
    );
}

#[test]
fn bru_files_read_back_the_same_and_secrets_go_to_the_new_store() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let from = MemoryStore::new();
    from.set("Staging", "password", "s3cret-value").unwrap();
    let to = MemoryStore::new();
    let out = dir.path().join("out");
    let exported =
        export::export_folder(&collection, None, &out, Format::Bru, true, &from, &to).unwrap();
    assert_eq!(exported.counts, (5, 3));
    assert_eq!(exported.secrets, 1);
    assert_eq!(
        to.get("Staging", "password").unwrap().as_deref(),
        Some("s3cret-value")
    );
    let lost = messages(&exported.report, Level::Lost);
    assert!(lost.is_empty(), "{lost:?}");

    let written = Collection::open(&out).unwrap();
    assert_eq!(written.format, FileKind::Bru);
    assert_eq!(written.name, "Shop API");
    assert_eq!(written.defaults.auth, collection.defaults.auth);
    assert_eq!(written.requests().len(), 5);
    let staging = written.environment("Staging").unwrap();
    assert!(
        staging
            .variables
            .iter()
            .any(|v| v.name == "password" && v.secret)
    );
    for file in fs::read_dir(&out).unwrap() {
        let text = fs::read_to_string(file.unwrap().path()).unwrap_or_default();
        assert!(!text.contains("s3cret-value"));
    }

    // Not into a folder with files in it.
    let again =
        export::export_folder(&collection, None, &out, Format::Bru, false, &from, &to).unwrap_err();
    assert!(matches!(again, ExportError::Write(_)), "{again}");
}

#[test]
fn opencollection_files_read_back_the_same_and_secrets_go_to_the_new_store() {
    let dir = tempfile::tempdir().unwrap();
    let collection = Collection::open(shop(dir.path())).unwrap();
    let from = MemoryStore::new();
    from.set("Staging", "password", "s3cret-value").unwrap();
    let to = MemoryStore::new();
    let out = dir.path().join("out");
    let exported = export::export_folder(
        &collection,
        Some(Path::new("orders")),
        &out,
        Format::OpenCollection,
        true,
        &from,
        &to,
    )
    .unwrap();
    let lost = messages(&exported.report, Level::Lost);
    assert!(lost.is_empty(), "{lost:?}");
    assert_eq!(
        to.get("Staging", "password").unwrap().as_deref(),
        Some("s3cret-value")
    );
    let written = Collection::open(&out).unwrap();
    assert_eq!(written.format, FileKind::OpenCollection);
    assert_eq!(written.problems, vec![]);
    assert_eq!(written.name, "Orders");
    assert!(out.join("opencollection.yml").is_file());
    for (_, entry) in written.requests() {
        assert_eq!(entry.path.extension().unwrap(), "yml");
    }
    let text = fs::read_to_string(out.join("environments/Staging.yml")).unwrap();
    assert!(
        text.contains("secret: true") && !text.contains("s3cret-value"),
        "{text}"
    );
}

#[test]
fn what_no_format_holds_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = shop(dir.path());
    fs::write(root.join("health.pre.py"), "print('hi')\n").unwrap();
    fs::write(
        root.join("keyed.butter"),
        "name = \"Keyed\"\nmethod = \"CONNECT\"\nurl = \"https://other.test/x\"\n\n[auth]\ntype = \"api_key\"\nkey = \"X-Key\"\nvalue = \"k\"\nplacement = \"query\"\n",
    )
    .unwrap();
    let collection = Collection::open(&root).unwrap();
    let exported = export::export(
        &collection,
        None,
        &Options::new(Format::OpenApi),
        &MemoryStore::new(),
    )
    .unwrap();
    assert_eq!(
        places(&exported.report, "Python scripts are left out."),
        ["Health check"]
    );
    assert_eq!(
        places(
            &exported.report,
            "CONNECT requests are left out: a description has no such operation."
        ),
        ["Keyed"]
    );
    let collection_file = export::export(
        &collection,
        None,
        &Options::new(Format::Collection),
        &MemoryStore::new(),
    )
    .unwrap();
    let back = import::read(&collection_file.text, &import::Options::default()).unwrap();
    let keyed = back.requests().find(|r| r.name == "Keyed").unwrap();
    assert_eq!(
        keyed.auth,
        Auth::ApiKey {
            key: "X-Key".into(),
            value: "k".into(),
            placement: ApiKeyPlacement::Query
        }
    );
}
