//! Importing OpenAPI 3.0 and 3.1 and Swagger 2.0 descriptions, and
//! importing a newer version into the collection made from one.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use butter_core::collection::{Collection, Format, ImportSettings, Node};
use butter_core::import::{self, Import, ImportError, Item, Level, Options, Source};
use butter_core::model::{
    About, ApiKeyPlacement, Auth, Body, ContentKind, Environment, Example, ExampleRequest,
    ExampleResponse, FormPart, KeyValue, Method, PartValue, Request, Variable,
};
use butter_core::secrets::MemoryStore;

fn fixture_text(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/import")
        .join(name);
    fs::read_to_string(path).unwrap()
}

fn parse(text: &str) -> Import {
    import::read(text, &Options::default()).unwrap_or_else(|e| panic!("{e}"))
}

fn read(name: &str) -> Import {
    parse(&fixture_text(name))
}

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue::new(name, value)
}

/// `pair` with what the description says of it.
fn of(pair: KeyValue, kind: &str, required: bool, description: &str) -> KeyValue {
    KeyValue {
        about: About {
            description: description.to_owned(),
            kind: kind.to_owned(),
            required,
        },
        ..pair
    }
}

fn off(name: &str, value: &str) -> KeyValue {
    KeyValue {
        enabled: false,
        ..KeyValue::new(name, value)
    }
}

fn var(name: &str, value: &str, secret: bool) -> Variable {
    Variable {
        name: name.to_owned(),
        value: value.to_owned(),
        enabled: true,
        secret,
    }
}

fn request<'a>(import: &'a Import, folder: &str, name: &str) -> &'a Request {
    import
        .items
        .iter()
        .find_map(|i| match i {
            Item::Folder { name: n, items, .. } if n == folder => Some(items),
            _ => None,
        })
        .and_then(|items| {
            items.iter().find_map(|i| match i {
                Item::Request(r, _) if r.name == name => Some(&**r),
                _ => None,
            })
        })
        .unwrap_or_else(|| panic!("no request {folder} / {name}"))
}

fn report(import: &Import) -> Vec<String> {
    import
        .report
        .notes()
        .iter()
        .map(|n| format!("{}: {} {:?}", n.level.as_str(), n.message, n.places))
        .collect()
}

fn names(items: &[Item]) -> Vec<&str> {
    items.iter().map(Item::name).collect()
}

// ----- OpenAPI 3.1 -----

#[test]
fn openapi_3_1_folders_settings_and_environments() {
    let import = read("openapi-3.1.yaml");
    assert_eq!(import.source, Source::OpenApi { major: 3, minor: 1 });
    assert_eq!(import.source.to_string(), "OpenAPI 3.1 description");
    assert_eq!(import.name.as_deref(), Some("Shop API"));
    // Tags in the order listed, then folders by path for untagged ones.
    assert_eq!(names(&import.items), ["users", "orders", "files", "login"]);
    let Item::Folder {
        defaults, items, ..
    } = &import.items[0]
    else {
        panic!()
    };
    assert_eq!(defaults.docs.as_deref(), Some("People with an account.\n"));
    assert_eq!(defaults.auth, Auth::Inherit);
    assert_eq!(
        names(items),
        ["Get a user", "Update a user", "Upload an avatar"]
    );
    let defaults = import.defaults.as_ref().unwrap();
    assert_eq!(
        defaults.auth,
        Auth::Bearer {
            token: "{{token}}".into()
        }
    );
    assert_eq!(
        defaults.docs.as_deref(),
        Some("Version 2.3.0\n\nOrders and users of the shop.\n")
    );
    let credentials = [
        var("token", "", true),
        var("apiKey", "", true),
        var("clientId", "", true),
        var("clientSecret", "", true),
    ];
    let mut production = vec![var("baseUrl", "https://api.shop.example.test/v2", false)];
    production.extend(credentials.clone());
    let mut staging = vec![
        var(
            "baseUrl",
            "https://{{region}}.staging.shop.example.test/v2",
            false,
        ),
        var("region", "eu", false),
    ];
    staging.extend(credentials);
    assert_eq!(
        import.environments,
        [
            Environment {
                name: "Production".into(),
                color: None,
                variables: production
            },
            Environment {
                name: "Staging".into(),
                color: None,
                variables: staging
            },
        ]
    );
}

#[test]
fn openapi_3_1_requests_field_by_field() {
    let import = read("openapi-3.1.yaml");
    assert_eq!(
        *request(&import, "orders", "listOrders"),
        Request {
            name: "listOrders".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/orders?status=open".into(),
            // Optional parameters are there, turned off.
            query: vec![
                of(
                    kv("status", "open"),
                    "string",
                    true,
                    "One of `open`, `shipped`."
                ),
                of(off("limit", "20"), "integer", false, ""),
                of(off("tags", "a,b"), "array of string", false, ""),
            ],
            auth: Auth::Inherit,
            docs: Some("Newest first.\n".into()),
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "orders", "Create an order"),
        Request {
            name: "Create an order".into(),
            method: Some(Method::Post),
            url: "{{baseUrl}}/orders".into(),
            headers: vec![of(kv("X-Trace", "on"), "string", true, "")],
            // Made from the schema: no read-only id, allOf parts merged.
            body: Body::Json(
                "{\n  \"items\": [\n    {\n      \"sku\": \"SKU-1\",\n      \"quantity\": 0\n    }\n  ],\n  \"note\": \"string\",\n  \"placed\": \"2026-01-01T00:00:00Z\"\n}"
                    .into()
            ),
            auth: Auth::Inherit,
            docs: Some(
                "| Field | Type | Description |\n| --- | --- | --- |\n\
                 | `items` | array of object, required |  |\n\
                 | `items[].sku` | string |  |\n\
                 | `items[].quantity` | integer |  |\n\
                 | `note` | string |  |\n\
                 | `placed` | string (date-time) |  |\n"
                    .into()
            ),
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "users", "Get a user"),
        Request {
            name: "Get a user".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/users/:userId".into(),
            path_params: vec![of(kv("userId", "42"), "integer", true, "")],
            headers: vec![kv("Cookie", "session=abc")],
            // `security: []`: no auth for this one.
            auth: Auth::None,
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "users", "Update a user"),
        Request {
            name: "Update a user".into(),
            method: Some(Method::Patch),
            url: "{{baseUrl}}/users/:userId".into(),
            path_params: vec![of(kv("userId", "42"), "integer", true, "")],
            headers: vec![kv("Content-Type", "application/merge-patch+json")],
            body: Body::Json("{\n  \"name\": \"Ada\"\n}".into()),
            auth: Auth::ApiKey {
                key: "X-Api-Key".into(),
                value: "{{apiKey}}".into(),
                placement: ApiKeyPlacement::Header
            },
            docs: Some("Deprecated.\n".into()),
            ..Request::default()
        }
    );
    assert_eq!(
        request(&import, "users", "Upload an avatar").body,
        Body::Multipart(vec![
            FormPart {
                name: "caption".into(),
                value: PartValue::Text("Me".into()),
                content_type: None,
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "image".into(),
                value: PartValue::Files(vec![]),
                content_type: None,
                enabled: true,
                about: of(kv("", ""), "file", false, "").about,
            },
        ])
    );
}

#[test]
fn openapi_3_1_other_bodies_auth_and_report() {
    let import = read("openapi-3.1.yaml");
    let file = request(&import, "files", "Download a file");
    assert_eq!(file.url, "{{baseUrl}}/files/{{name}}.json");
    let login = request(&import, "login", "Log in");
    assert_eq!(
        login.body,
        Body::Form(vec![
            kv("user", "ada"),
            of(kv("remember", "false"), "boolean", false, "")
        ])
    );
    assert_eq!(
        login.auth,
        Auth::OAuth2 {
            fields: vec![
                kv("grant_type", "client_credentials"),
                kv("access_token_url", "https://auth.shop.example.test/token"),
                kv("client_id", "{{clientId}}"),
                kv("client_secret", "{{clientSecret}}"),
                kv("scope", "read write"),
            ]
        }
    );
    let csv = request(&import, "orders", "Import a report");
    assert_eq!(csv.body, Body::Text("id,total\n1,10\n".into()));
    assert_eq!(csv.headers, [kv("Content-Type", "text/csv")]);
    assert_eq!(
        report(&import),
        [
            r#"changed: Cookie parameters are sent in a Cookie header. ["users / Get a user"]"#,
            r#"changed: The form has file parts: choose the files to send. ["users / Upload an avatar"]"#,
            r#"changed: A path parameter that is only part of a segment is written as a variable, such as {{name}}: give it a value in the environment. ["files / Download a file"]"#,
            r#"left out: Other body types the operation takes are left out: application/xml. ["orders / Create an order"]"#,
            r#"kept, not used yet: OAuth 2.0 settings are kept, but Butter doesn't fetch OAuth 2.0 tokens yet: these requests are sent without one. ["login / Log in"]"#,
        ]
    );
}

// ----- OpenAPI 3.0 -----

#[test]
fn openapi_3_0_refs_loops_and_relative_servers() {
    let import = read("openapi-3.0.json");
    assert_eq!(import.source, Source::OpenApi { major: 3, minor: 0 });
    // No tags: a folder by the first path segment.
    assert_eq!(names(&import.items), ["pets"]);
    // A schema that holds itself stops at its first repeat.
    assert_eq!(
        request(&import, "pets", "addPet").body,
        Body::Json("{\n  \"name\": \"Rex\"\n}".into())
    );
    let owner = request(&import, "pets", "GET /pets/{petId}/owner");
    assert_eq!(owner.path_params, [of(kv("petId", ""), "string", true, "")]);
    assert_eq!(
        import.environments,
        [Environment {
            name: "Pets".into(),
            color: None,
            variables: vec![var("baseUrl", "/api/v3", false)]
        }]
    );
    assert_eq!(
        report(&import),
        [
            r#"not imported: common.yaml#/components/parameters/Locale is in another file, which Butter doesn't fetch; what it describes is left out. ["pets / GET /pets/{petId}/owner"]"#,
            "changed: The server address /api/v3 is relative to where the description is published: add the host to baseUrl. []",
        ]
    );
}

// ----- Swagger 2.0 -----

#[test]
fn swagger_2_0() {
    let import = read("swagger-2.0.json");
    assert_eq!(import.source, Source::OpenApi { major: 2, minor: 0 });
    assert_eq!(import.source.to_string(), "Swagger 2.0 description");
    assert_eq!(
        import.defaults.as_ref().unwrap().auth,
        Auth::ApiKey {
            key: "api_key".into(),
            value: "{{key}}".into(),
            placement: ApiKeyPlacement::Query
        }
    );
    assert_eq!(
        *request(&import, "items", "Get an item"),
        Request {
            name: "Get an item".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/items/:id".into(),
            query: vec![of(off("expand", "false"), "boolean", false, "")],
            path_params: vec![of(kv("id", "7"), "integer", true, "")],
            auth: Auth::Inherit,
            ..Request::default()
        }
    );
    let replace = request(&import, "items", "Replace an item");
    assert_eq!(
        replace.body,
        Body::Json("{\n  \"name\": \"Lamp\",\n  \"price\": 0\n}".into())
    );
    assert_eq!(
        replace.auth,
        Auth::Basic {
            username: "{{username}}".into(),
            password: "{{password}}".into()
        }
    );
    assert_eq!(
        request(&import, "items", "Add a photo").body,
        Body::Multipart(vec![
            FormPart {
                name: "title".into(),
                value: PartValue::Text("Front".into()),
                content_type: None,
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "file".into(),
                value: PartValue::Files(vec![]),
                content_type: None,
                enabled: true,
                about: of(kv("", ""), "file", true, "").about,
            },
        ])
    );
    assert_eq!(
        request(&import, "search", "Search").body,
        Body::Form(vec![
            of(kv("q", "lamp"), "string", true, ""),
            of(off("page", ""), "integer", false, "")
        ])
    );
    let names: Vec<&str> = import
        .environments
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["store.example.test (https)", "store.example.test (http)"]
    );
    assert_eq!(
        import.environments[1].variables[0],
        var("baseUrl", "http://store.example.test/v1", false)
    );
}

#[test]
fn errors() {
    let err = |text: &str| import::read(text, &Options::default()).unwrap_err();
    assert!(matches!(
        err("openapi: 3.0.0\ninfo: {title: Empty}\npaths: {}\n"),
        ImportError::Empty(Source::OpenApi { major: 3, minor: 0 })
    ));
    // An unknown major version isn't taken for one.
    assert!(matches!(
        err("openapi: 4.0.0\npaths: {}\n"),
        ImportError::NotRecognized
    ));
}

// ----- Writing and updating -----

fn new_collection(dir: &Path, import: &Import, format: Format) -> Collection {
    let root = dir.join("shop");
    Collection::create(&root, "Shop", format).unwrap();
    let collection = Collection::open(&root).unwrap();
    let added = collection
        .add_import(
            Path::new(""),
            import,
            ImportSettings::Collection,
            &MemoryStore::new(),
        )
        .unwrap();
    assert!(added.sync.is_none());
    let collection = Collection::open(&root).unwrap();
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
    collection
}

#[test]
fn written_in_both_formats() {
    for fixture in ["openapi-3.1.yaml", "swagger-2.0.json"] {
        let import = read(fixture);
        for format in [Format::Butter, Format::Bru] {
            let dir = tempfile::tempdir().unwrap();
            let collection = new_collection(dir.path(), &import, format);
            let expected: Vec<&Request> = import.requests().collect();
            let got: Vec<Request> = collection
                .requests()
                .into_iter()
                .map(|(_, e)| Request {
                    seq: None,
                    ..e.request.clone()
                })
                .collect();
            assert_eq!(got.len(), expected.len());
            for (want, got) in expected.iter().zip(&got) {
                assert_eq!(*want, got, "{fixture} {format:?}");
            }
            assert_eq!(collection.defaults, *import.defaults.as_ref().unwrap());
            assert_eq!(collection.environments.len(), import.environments.len());
        }
    }
}

/// The 3.1 fixture, a version later: a new operation in `users`, a new
/// query parameter for `listOrders`, and `/reports` gone.
fn newer() -> String {
    fixture_text("openapi-3.1.yaml")
        .replace(
            "  /reports:\n    post:\n      tags: [orders]\n      summary: Import a report\n      requestBody:\n        content:\n          text/csv:\n            schema: { type: string }\n            example: \"id,total\\n1,10\\n\"\n",
            "  /users:\n    get:\n      tags: [users]\n      summary: List users\n",
        )
        .replace(
            "        - name: Accept\n          in: header",
            "        - name: since\n          in: query\n          schema: { type: string, format: date }\n        - name: Accept\n          in: header",
        )
}

fn by_name<'a>(collection: &'a Collection, name: &str) -> (&'a Path, &'a Request) {
    collection
        .requests()
        .into_iter()
        .find(|(_, e)| e.request.name == name)
        .map_or_else(
            || panic!("no request {name}"),
            |(_, e)| (e.path.as_path(), &e.request),
        )
}

#[test]
fn a_newer_version_adds_operations_and_keeps_edits() {
    let dir = tempfile::tempdir().unwrap();
    let collection = new_collection(dir.path(), &read("openapi-3.1.yaml"), Format::Butter);
    assert!(!newer().contains("/reports"), "the fixture changed");
    // The user's own edit.
    let (path, _) = by_name(&collection, "listOrders");
    let file = collection.root.join(path);
    let text = fs::read_to_string(&file)
        .unwrap()
        .replace("status=open", "status=shipped");
    fs::write(&file, text).unwrap();
    let collection = Collection::open(&collection.root).unwrap();

    let added = collection
        .add_import(
            Path::new(""),
            &parse(&newer()),
            ImportSettings::Folder,
            &MemoryStore::new(),
        )
        .unwrap();
    let synced = added.sync.as_ref().expect("an update");
    assert_eq!(added.paths, [PathBuf::from("users/list-users.butter")]);
    assert!(added.environments.is_empty(), "{:?}", added.environments);
    // Seven match; listOrders is up for review.
    assert_eq!(synced.unchanged, 6);
    let notes: Vec<String> = synced
        .report
        .notes()
        .iter()
        .map(|n| format!("{}: {} {:?}", n.level.as_str(), n.message, n.places))
        .collect();
    assert_eq!(
        notes,
        [
            r#"changed: The description now has the query parameter since: the request is kept as it is, for you to review. ["orders / listOrders"]"#,
            r#"changed: The description no longer has this operation: the request is kept as it is. ["orders / Import a report"]"#,
            "left out: The environment Production is already there and is kept as it is. []",
            "left out: The environment Staging is already there and is kept as it is. []",
        ]
    );
    let collection = Collection::open(&collection.root).unwrap();
    assert_eq!(collection.requests().len(), 9);
    let (_, list) = by_name(&collection, "listOrders");
    assert_eq!(
        list.url, "{{baseUrl}}/orders?status=shipped",
        "the edit is kept"
    );
    assert!(list.query.iter().all(|q| q.name != "since"));
    // Added at the end of its tag's folder.
    let (_, users) = by_name(&collection, "List users");
    assert_eq!(users.seq, Some(4));
}

#[test]
fn a_newer_version_into_the_folder_of_a_first_import() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("mine");
    Collection::create(&root, "Mine", Format::Bru).unwrap();
    let collection = Collection::open(&root).unwrap();
    let store = MemoryStore::new();
    let first = collection
        .add_import(
            Path::new(""),
            &read("openapi-3.1.yaml"),
            ImportSettings::Folder,
            &store,
        )
        .unwrap();
    assert!(first.sync.is_none());
    assert_eq!(first.paths, [PathBuf::from("shop-api")]);
    let collection = Collection::open(&root).unwrap();
    let again = collection
        .add_import(
            Path::new(""),
            &parse(&newer()),
            ImportSettings::Folder,
            &store,
        )
        .unwrap();
    assert!(again.sync.is_some());
    assert_eq!(
        again.paths,
        [PathBuf::from("shop-api/users/list-users.bru")]
    );
    let collection = Collection::open(&root).unwrap();
    let top: Vec<&str> = collection
        .items
        .iter()
        .map(|n| match n {
            Node::Folder(f) => f.name.as_str(),
            Node::Request(r) => r.request.name.as_str(),
        })
        .collect();
    assert_eq!(top, ["Shop API"]);
}

/// Every file under `root`, with what is in it.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            let text = fs::read(&path).unwrap();
            found.insert(path, text);
        }
    }
    found
}

#[test]
fn a_preview_says_what_the_update_then_does() {
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        // Without descriptions, for the update to add them.
        let mut first = read("openapi-3.1.yaml");
        first.environments.pop();
        let bare = |item: &mut Item| {
            if let Item::Folder { items, .. } = item {
                for item in items {
                    if let Item::Request(request, _) = item {
                        request.docs = None;
                    }
                }
            }
        };
        first.items.iter_mut().for_each(bare);
        let collection = new_collection(dir.path(), &first, format);
        let before = files(&collection.root);
        let mut import = parse(&newer());
        let Item::Folder { items, .. } = &mut import.items[0] else {
            panic!("no folder");
        };
        let Item::Request(request, examples) = &mut items[0] else {
            panic!("no request");
        };
        for status in [200, 404] {
            examples.push(Example {
                name: format!("Answer {status}"),
                description: None,
                request: ExampleRequest::of(request),
                response: ExampleResponse {
                    status: Some(status),
                    reason: String::new(),
                    headers: Vec::new(),
                    content: ContentKind::Json,
                    body: "{}".to_owned(),
                },
            });
        }

        let preview = collection
            .preview_update(Path::new(""), &import)
            .unwrap()
            .expect("an update");
        assert_eq!(files(&collection.root), before, "{format:?}");
        assert!(preview.paths.is_empty(), "{:?}", preview.paths);
        assert!(
            preview.environments.is_empty(),
            "{:?}",
            preview.environments
        );

        let done = collection
            .add_import(
                Path::new(""),
                &import,
                ImportSettings::Folder,
                &MemoryStore::new(),
            )
            .unwrap();
        assert_ne!(files(&collection.root), before, "{format:?}");
        assert_eq!(done.environments, ["Staging"]);
        assert_eq!(preview.examples_left_out, done.examples_left_out);
        let (preview, done) = (preview.sync.unwrap(), done.sync.unwrap());
        assert_eq!(format!("{preview:?}"), format!("{done:?}"), "{format:?}");
        assert_eq!(done.environments, ["Staging"]);
        let [Item::Folder { name, items, .. }] = &done.new[..] else {
            panic!("{:?}", done.new);
        };
        assert_eq!((name.as_str(), names(items)), ("users", vec!["List users"]));
        assert_eq!(
            done.news(),
            "1 request, 2 examples and 1 environment added, and descriptions to 3 requests"
        );
    }
}

#[test]
fn a_first_import_has_no_update_to_preview() {
    let dir = tempfile::tempdir().unwrap();
    let collection = new_collection(dir.path(), &read("swagger-2.0.json"), Format::Butter);
    let preview = collection.preview_update(Path::new(""), &read("openapi-3.0.json"));
    assert!(preview.unwrap().is_none());
}

#[test]
fn a_description_that_matches_nothing_is_a_first_import() {
    let dir = tempfile::tempdir().unwrap();
    let collection = new_collection(dir.path(), &read("swagger-2.0.json"), Format::Butter);
    let added = collection
        .add_import(
            Path::new(""),
            &read("openapi-3.0.json"),
            ImportSettings::Folder,
            &MemoryStore::new(),
        )
        .unwrap();
    assert!(added.sync.is_none());
    assert_eq!(added.paths, [PathBuf::from("pets")]);
}

/// How long this thread has kept a processor busy.
fn busy() -> Duration {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    Duration::from_nanos(stat.split(' ').next().unwrap().parse().unwrap())
}

/// How long importing `paths` paths of two operations each takes.
fn time_to_import(paths: usize) -> Duration {
    let mut spec = String::from(
        "openapi: 3.0.0\ninfo: {title: Big, version: '1'}\nservers: [{url: 'https://big.example.test'}]\npaths:\n",
    );
    for i in 0..paths {
        let _ = write!(
            spec,
            "  /things{i}/{{id}}:\n    get:\n      tags: [t{}]\n      parameters: [{{name: id, in: path, required: true, schema: {{type: integer}}}}]\n    post:\n      tags: [t{}]\n      requestBody: {{content: {{application/json: {{schema: {{$ref: '#/components/schemas/Thing'}}}}}}}}\n",
            i % 40,
            i % 40
        );
    }
    spec.push_str("components:\n  schemas:\n    Thing:\n      type: object\n      properties:\n");
    for i in 0..200 {
        let _ = writeln!(spec, "        field{i}: {{type: string}}");
    }
    let start = busy();
    let import = parse(&spec);
    let elapsed = busy().saturating_sub(start);
    assert_eq!(import.counts(), (2 * paths, 40));
    elapsed
}

/// Ten times the operations take about ten times as long, however fast or
/// busy the computer is. Work that grows with the square of them would take
/// a hundred times as long.
#[test]
fn thousands_of_operations_take_no_longer_each() {
    let small = time_to_import(300);
    let large = time_to_import(3000);
    assert!(large < small * 30, "{small:?} for 600, {large:?} for 6000");
}

#[test]
fn levels_have_names() {
    assert_eq!(Level::Changed.as_str(), "changed");
}
