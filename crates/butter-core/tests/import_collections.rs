//! Importing the collection, environment and workspace files other API
//! clients export, and writing them into collections of both formats.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format, ImportSettings, Node};
use butter_core::import::{self, Import, ImportError, Item, Level, Options, Source};
use butter_core::model::{
    ApiKeyPlacement, Auth, Body, BodyFile, Defaults, Environment, FormPart, KeyValue, Method,
    PartValue, Request, RequestKind, Variable,
};
use butter_core::secrets::{MemoryStore, SecretStore};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/import")
        .join(name);
    fs::read_to_string(path).unwrap()
}

fn read(name: &str) -> Import {
    import::read(&fixture(name), &Options::default()).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn kv(name: &str, value: &str) -> KeyValue {
    KeyValue::new(name, value)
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

/// The request at `path`, as `Folder/Name`.
fn request<'a>(import: &'a Import, path: &str) -> &'a Request {
    let mut items = import.items.as_slice();
    let mut parts: Vec<&str> = path.split('/').collect();
    let last = parts.pop().unwrap();
    for part in parts {
        items = items
            .iter()
            .find_map(|i| match i {
                Item::Folder { name, items, .. } if name == part => Some(items.as_slice()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no folder {part}"));
    }
    items
        .iter()
        .find_map(|i| match i {
            Item::Request(r) if r.name == last => Some(&**r),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no request {path}"))
}

fn folder<'a>(import: &'a Import, name: &str) -> &'a Defaults {
    import
        .items
        .iter()
        .find_map(|i| match i {
            Item::Folder {
                name: n, defaults, ..
            } if n == name => Some(&**defaults),
            _ => None,
        })
        .unwrap()
}

fn names(items: &[Item]) -> Vec<&str> {
    items.iter().map(Item::name).collect()
}

/// Notes as `level: message [places]`, for comparing whole reports.
fn report(import: &Import) -> Vec<String> {
    import
        .report
        .notes()
        .iter()
        .map(|n| format!("{}: {} {:?}", n.level.as_str(), n.message, n.places))
        .collect()
}

// ----- Collection files, format 2.1 and 2.0 -----

#[test]
fn a_collection_file_its_order_and_its_settings() {
    let import = read("collection-v21.json");
    assert_eq!(import.source, Source::Collection { minor: 1 });
    assert_eq!(import.source.to_string(), "collection file (format 2.1)");
    assert_eq!(import.name.as_deref(), Some("Shop API"));
    assert_eq!(
        names(&import.items),
        [
            "Users",
            "Log in",
            "Search",
            "Token",
            "Signed",
            "Import feed",
            "Upload file",
            "Purge",
            "Health"
        ]
    );
    let Item::Folder { items, .. } = &import.items[0] else {
        panic!()
    };
    assert_eq!(
        names(items),
        ["List users", "Get user", "Create user", "Upload avatar"]
    );
    assert_eq!(
        import.defaults,
        Some(Defaults {
            headers: vec![],
            auth: Auth::Bearer {
                token: "{{token}}".into()
            },
            vars_pre_request: vec![
                kv("baseUrl", "https://shop.example.test/api"),
                kv("pageSize", "20"),
                // Secret: its value isn't written to a file.
                kv("signingKey", ""),
                off("legacy", "x"),
            ],
            vars_post_response: vec![],
            script_pre_request: Some(
                "console.log('collection');\npm.sendRequest('https://shop.example.test/ping', () => {});\n".into()
            ),
            script_post_response: None,
            tests: None,
            docs: Some("Orders and users of the shop.\n".into()),
        })
    );
    assert_eq!(
        *folder(&import, "Users"),
        Defaults {
            headers: vec![],
            auth: Auth::Basic {
                username: "admin".into(),
                password: "{{adminPassword}}".into()
            },
            vars_pre_request: vec![kv("usersPath", "users")],
            vars_post_response: vec![],
            script_pre_request: None,
            script_post_response: None,
            tests: Some("test('ok', () => expect(res.status).to.equal(200));\n".into()),
            docs: Some("Everything about users.\n".into()),
        }
    );
    assert!(import.environments.is_empty(), "{:?}", import.environments);
}

#[test]
fn a_collection_files_requests_field_by_field() {
    let import = read("collection-v21.json");
    assert_eq!(
        *request(&import, "Users/List users"),
        Request {
            name: "List users".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/users?page=1&limit={{pageSize}}".into(),
            query: vec![
                kv("page", "1"),
                kv("limit", "{{pageSize}}"),
                off("sort", "name")
            ],
            headers: vec![kv("Accept", "application/json"), off("X-Debug", "1")],
            auth: Auth::Inherit,
            docs: Some("All users, a page at a time.\n".into()),
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "Users/Get user"),
        Request {
            name: "Get user".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/users/:id".into(),
            path_params: vec![kv("id", "42")],
            auth: Auth::Inherit,
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "Users/Create user"),
        Request {
            name: "Create user".into(),
            method: Some(Method::Post),
            url: "{{baseUrl}}/users".into(),
            // The Content-Type header is what Butter sends for JSON anyway.
            body: Body::Json("{\n  \"id\": \"{{$guid}}\",\n  \"name\": \"Ada\"\n}".into()),
            auth: Auth::None,
            script_pre_request: Some("vars.set('now', Date.now());\n".into()),
            tests: Some("test('created', () => expect(res.status).to.equal(201));\n".into()),
            ..Request::default()
        }
    );
    assert_eq!(
        request(&import, "Users/Upload avatar").body,
        Body::Multipart(vec![
            FormPart {
                name: "caption".into(),
                value: PartValue::Text("Me".into()),
                content_type: None,
                enabled: true
            },
            FormPart {
                name: "image".into(),
                value: PartValue::Files(vec![PathBuf::from("/home/me/avatar.png")]),
                content_type: Some("image/png".into()),
                enabled: true
            },
            FormPart {
                name: "thumb".into(),
                value: PartValue::Files(vec![]),
                content_type: None,
                enabled: true
            },
            FormPart {
                name: "old".into(),
                value: PartValue::Text("x".into()),
                content_type: None,
                enabled: false
            },
        ])
    );
}

#[test]
fn a_collection_files_bodies_and_auth() {
    let import = read("collection-v21.json");
    // Butter writes the multipart header itself, with its own boundary.
    assert!(
        request(&import, "Users/Upload avatar").headers.is_empty(),
        "{:?}",
        request(&import, "Users/Upload avatar").headers
    );
    let login = request(&import, "Log in");
    assert_eq!(
        login.body,
        Body::Form(vec![kv("user", "ada"), off("remember", "1")])
    );
    assert_eq!(
        login.auth,
        Auth::ApiKey {
            key: "api_key".into(),
            value: "{{apiKey}}".into(),
            placement: ApiKeyPlacement::Query
        }
    );
    let search = request(&import, "Search");
    assert_eq!(search.kind, RequestKind::GraphQl);
    assert_eq!(
        search.body,
        Body::GraphQl {
            query: "query { users { id } }".into(),
            variables: "{\"first\": 10}".into()
        }
    );
    assert_eq!(
        request(&import, "Token").auth,
        Auth::OAuth2 {
            fields: vec![
                kv("grant_type", "client_credentials"),
                kv("access_token_url", "https://auth.example.test/token"),
                kv("client_id", "shop"),
                kv("client_secret", "{{clientSecret}}"),
                kv("scope", "orders"),
            ]
        }
    );
    assert_eq!(
        request(&import, "Signed").auth,
        Auth::Unknown {
            mode: "hawk".into(),
            fields: vec![kv("authId", "id"), kv("authKey", "key")]
        }
    );
    let feed = request(&import, "Import feed");
    assert_eq!(feed.body, Body::Xml("<feed/>".into()));
    assert!(feed.headers.is_empty(), "{:?}", feed.headers);
    let upload = request(&import, "Upload file");
    assert_eq!(
        upload.body,
        Body::File(vec![BodyFile {
            path: PathBuf::from("data/orders.csv"),
            content_type: Some("text/csv".into()),
            enabled: true
        }])
    );
    assert!(upload.headers.is_empty(), "the file carries its type");
    let purge = request(&import, "Purge");
    assert_eq!(
        (purge.method, &purge.body),
        (Some(Method::Get), &Body::None)
    );
    let health = request(&import, "Health");
    assert_eq!(health.url, "https://shop.example.test/health");
    assert_eq!(health.auth, Auth::Inherit);
}

#[test]
fn a_collection_files_report() {
    let import = read("collection-v21.json");
    assert_eq!(
        report(&import),
        [
            r#"not imported: {{$guid}} is a built-in value Butter doesn't fill in; it is kept as written. ["Users / Create user"]"#,
            r#"not imported: The file part thumb has no file chosen, so it sends nothing. ["Users / Upload avatar"]"#,
            r#"not imported: Hawk auth isn't supported: its settings are kept, but requests using it won't send until it is. ["Signed"]"#,
            r#"not imported: The method PURGE can't be sent by Butter; the request was imported as GET. ["Purge"]"#,
            r#"not imported: Scripts use `pm.sendRequest`, which Butter's scripts don't support: they stop with an error there. ["Shop API"]"#,
            r#"not imported: The secret variable signingKey is kept without its value: values marked secret are only kept in environments, where they go to the secret store. ["Shop API"]"#,
            r#"changed: File paths are kept as written: check the files are there on this computer. ["Users / Upload avatar", "Upload file"]"#,
            r#"changed: The multipart Content-Type header is written by Butter, with the boundary of the form it sends. ["Users / Upload avatar"]"#,
            r#"left out: Saved example responses are left out. ["Users / List users"]"#,
            r#"left out: Request options (followRedirects) are left out. ["Log in"]"#,
            r#"left out: Saved OAuth 2.0 access tokens are left out; a new one is fetched when needed. ["Token"]"#,
            r#"left out: OAuth 2.0 settings Butter doesn't have are left out: audience. ["Token"]"#,
            r#"left out: A body that was turned off is left out. ["Purge"]"#,
            r#"kept, not used yet: Scripts are kept as they are, but Butter doesn't run scripts yet. ["Users", "Users / Create user", "Shop API"]"#,
            r#"kept, not used yet: OAuth 2.0 settings are kept, but Butter doesn't fetch OAuth 2.0 tokens yet: these requests are sent without one. ["Token"]"#,
        ]
    );
    assert!(!import.report.is_complete());
}

#[test]
fn format_2_0_writes_auth_as_an_object_and_urls_in_parts() {
    let import = read("collection-v20.json");
    assert_eq!(import.source, Source::Collection { minor: 0 });
    assert_eq!(
        *request(&import, "Status"),
        Request {
            name: "Status".into(),
            method: Some(Method::Get),
            url: "https://old.example.test:8443/status".into(),
            headers: vec![kv("Accept", "text/plain"), kv("X-Trace", "on")],
            auth: Auth::Digest {
                username: "ops".into(),
                password: "pw".into()
            },
            ..Request::default()
        }
    );
    assert_eq!(import.defaults.as_ref().unwrap().auth, Auth::None);
    assert_eq!(
        report(&import),
        [
            r#"left out: Digest settings Butter works out from the server's challenge are left out: realm, algorithm. ["Status"]"#
        ]
    );
}

#[test]
fn an_environment_file() {
    let import = read("environment.json");
    assert_eq!(import.source, Source::Environment);
    assert!(import.items.is_empty(), "{:?}", import.items);
    assert_eq!(
        import.environments,
        [Environment {
            name: "Development".into(),
            variables: vec![
                var("baseUrl", "http://localhost:8080/api", false),
                var("token", "dev-token-123", true),
                Variable {
                    enabled: false,
                    ..var("unused", "x", false)
                },
            ]
        }]
    );
    assert!(import.report.is_empty(), "{:?}", import.report);
}

#[test]
fn a_collection_with_its_environments() {
    let merged =
        Import::merge(vec![read("collection-v21.json"), read("environment.json")]).unwrap();
    assert_eq!(merged.source, Source::Several);
    assert_eq!(merged.name.as_deref(), Some("Shop API"));
    assert_eq!(merged.items.len(), 9);
    assert_eq!(merged.environments.len(), 1);
    assert_eq!(
        merged.report.notes().len(),
        read("collection-v21.json").report.notes().len()
    );
}

// ----- Workspace exports, versions 4 and 5 -----

#[test]
fn a_version_4_workspace() {
    let import = read("workspace-v4.json");
    assert_eq!(import.source, Source::Workspace { version: 4 });
    assert_eq!(import.source.to_string(), "workspace export (version 4)");
    assert_eq!(import.name.as_deref(), Some("Shop"));
    // In the order of their sort keys, not of the file.
    assert_eq!(
        names(&import.items),
        ["Documents", "Create order", "Search", "Sign in"]
    );
    assert_eq!(
        import.defaults,
        Some(Defaults {
            vars_pre_request: vec![
                kv("baseUrl", "https://shop.example.test"),
                kv("paging.page", "1"),
                kv("paging.size", "50"),
                kv("tags", "[\"a\",\"b\"]"),
            ],
            docs: Some("The shop's API.\n".into()),
            ..Defaults::default()
        })
    );
    assert_eq!(
        *folder(&import, "Documents"),
        Defaults {
            headers: vec![kv("X-Team", "docs")],
            auth: Auth::Bearer {
                token: "{{token}}".into()
            },
            vars_pre_request: vec![kv("docTitle", "Quarterly report")],
            script_pre_request: Some("req.addHeader({ key: 'X-Req', value: '1' });\n".into()),
            ..Defaults::default()
        }
    );
    assert_eq!(
        *request(&import, "Documents/List documents"),
        Request {
            name: "List documents".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/documents?archived=false&page={{paging.page}}".into(),
            query: vec![
                kv("archived", "false"),
                kv("page", "{{paging.page}}"),
                off("debug", "1")
            ],
            headers: vec![kv("Accept", "application/json")],
            auth: Auth::Inherit,
            docs: Some("Newest first.\n".into()),
            ..Request::default()
        }
    );
}

#[test]
fn a_version_4_workspaces_requests() {
    let import = read("workspace-v4.json");
    assert_eq!(
        *request(&import, "Documents/Upload document"),
        Request {
            name: "Upload document".into(),
            method: Some(Method::Post),
            url: "{{baseUrl}}/documents".into(),
            body: Body::Multipart(vec![
                FormPart {
                    name: "title".into(),
                    value: PartValue::Text("{{docTitle}}".into()),
                    content_type: None,
                    enabled: true
                },
                FormPart {
                    name: "file".into(),
                    value: PartValue::Files(vec![PathBuf::from("/home/me/report.pdf")]),
                    content_type: None,
                    enabled: true
                },
                FormPart {
                    name: "draft".into(),
                    value: PartValue::Text("true".into()),
                    content_type: None,
                    enabled: false
                },
            ]),
            auth: Auth::Inherit,
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "Create order"),
        Request {
            name: "Create order".into(),
            method: Some(Method::Post),
            url: "{{baseUrl}}/orders/:shop".into(),
            path_params: vec![kv("shop", "main")],
            headers: vec![kv("Cookie", "session={{session}}")],
            body: Body::Json("{\"id\": \"{% uuid 'v4' %}\", \"item\": \"{{item}}\"}".into()),
            auth: Auth::None,
            script_post_response: Some("const body = res.json();\n".into()),
            settings: vec![kv("encodeUrl", "false")],
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "Search"),
        Request {
            name: "Search".into(),
            kind: RequestKind::GraphQl,
            method: Some(Method::Post),
            url: "{{baseUrl}}/graphql".into(),
            headers: vec![kv("Authorization", "Token abc")],
            body: Body::GraphQl {
                query: "{ orders { id } }".into(),
                variables: "{\n  \"first\": 5\n}".into()
            },
            auth: Auth::None,
            ..Request::default()
        }
    );
}

#[test]
fn a_version_4_workspaces_bodies_auth_and_environments() {
    let import = read("workspace-v4.json");
    let sign_in = request(&import, "Sign in");
    assert_eq!(sign_in.body, Body::Form(vec![kv("user", "ada")]));
    assert!(sign_in.headers.is_empty(), "{:?}", sign_in.headers);
    assert_eq!(
        sign_in.auth,
        Auth::OAuth2 {
            fields: vec![
                kv("grant_type", "authorization_code"),
                kv("authorization_url", "https://auth.example.test/authorize"),
                kv("access_token_url", "https://auth.example.test/token"),
                kv("client_id", "shop"),
                kv("callback_url", "http://localhost/callback"),
                kv("pkce", "true"),
                kv("credentials_placement", "basic_auth_header"),
            ]
        }
    );
    // Sub-environments, in order; a private one's values are secret.
    assert_eq!(
        import.environments,
        [
            Environment {
                name: "Local".into(),
                variables: vec![
                    var("baseUrl", "http://localhost:3000", false),
                    var("token", "local-token", false)
                ]
            },
            Environment {
                name: "Production".into(),
                variables: vec![
                    var("token", "prod-token", true),
                    var("session", "prod-session", true)
                ]
            },
        ]
    );
    assert_eq!(
        report(&import),
        [
            r#"not imported: The template tag uuid isn't run by Butter; it is kept as written. ["Create order"]"#,
            r#"not imported: WebSocket requests are left out: Butter sends HTTP and GraphQL requests. ["Live orders"]"#,
            r#"changed: File paths are kept as written: check the files are there on this computer. ["Documents / Upload document"]"#,
            r#"changed: An API key sent as a cookie is sent with a Cookie header. ["Create order"]"#,
            r#"changed: A bearer token with the prefix Token is sent as an Authorization header. ["Search"]"#,
            "left out: Saved cookies are left out. []",
            "left out: API design documents are left out. []",
            r#"left out: Request settings are left out (follow redirects: off). ["Create order"]"#,
            r#"left out: OAuth 2.0 settings Butter doesn't have are left out: audience. ["Sign in"]"#,
            r#"kept, not used yet: Scripts are kept as they are, but Butter doesn't run scripts yet. ["Documents", "Create order"]"#,
            r#"kept, not used yet: OAuth 2.0 settings are kept, but Butter doesn't fetch OAuth 2.0 tokens yet: these requests are sent without one. ["Sign in"]"#,
        ]
    );
}

#[test]
fn a_version_4_workspace_in_yaml() {
    let import = read("workspace-v4.yaml");
    assert_eq!(import.source, Source::Workspace { version: 4 });
    assert_eq!(
        *request(&import, "Ping"),
        Request {
            name: "Ping".into(),
            method: Some(Method::Get),
            url: "{{host}}/ping".into(),
            headers: vec![kv("Accept", "text/plain")],
            auth: Auth::Basic {
                username: "me".into(),
                password: "{{password}}".into()
            },
            ..Request::default()
        }
    );
    assert!(import.report.is_empty(), "{:?}", import.report);
}

#[test]
fn a_version_5_workspace() {
    let import = read("workspace-v5.yaml");
    assert_eq!(import.source, Source::Workspace { version: 5 });
    assert_eq!(import.name.as_deref(), Some("Shop"));
    assert_eq!(names(&import.items), ["Documents", "Create order"]);
    assert_eq!(
        import.defaults.as_ref().unwrap().vars_pre_request,
        [
            kv("baseUrl", "https://shop.example.test"),
            kv("paging.page", "1")
        ]
    );
    assert_eq!(
        *folder(&import, "Documents"),
        Defaults {
            headers: vec![kv("X-Team", "docs")],
            auth: Auth::Basic {
                username: "docs".into(),
                password: "{{docsPassword}}".into()
            },
            vars_pre_request: vec![kv("docTitle", "Quarterly report")],
            script_pre_request: Some("console.log(\"folder\");\n".into()),
            ..Defaults::default()
        }
    );
    assert_eq!(
        *request(&import, "Documents/List documents"),
        Request {
            name: "List documents".into(),
            method: Some(Method::Get),
            url: "{{baseUrl}}/documents?page={{paging.page}}".into(),
            query: vec![kv("page", "{{paging.page}}")],
            headers: vec![kv("Accept", "application/json")],
            auth: Auth::Inherit,
            docs: Some("Newest first.\n".into()),
            ..Request::default()
        }
    );
    assert_eq!(
        *request(&import, "Create order"),
        Request {
            name: "Create order".into(),
            method: Some(Method::Post),
            url: "{{baseUrl}}/orders".into(),
            headers: vec![off("X-Old", "1")],
            body: Body::Json("{\n  \"item\": \"{{item}}\"\n}".into()),
            auth: Auth::AwsV4 {
                access_key_id: "AKIA".into(),
                secret_access_key: "{{awsSecret}}".into(),
                session_token: String::new(),
                service: "execute-api".into(),
                region: "eu-west-1".into(),
                profile_name: String::new()
            },
            script_post_response: Some("const order = res.json();\n".into()),
            ..Request::default()
        }
    );
    assert_eq!(
        import.environments,
        [
            Environment {
                name: "Local".into(),
                variables: vec![var("baseUrl", "http://localhost:3000", false)]
            },
            Environment {
                name: "Production".into(),
                variables: vec![var("awsSecret", "prod-secret", true)]
            },
        ]
    );
    assert_eq!(
        report(&import),
        [
            r#"not imported: gRPC requests are left out: Butter sends HTTP and GraphQL requests. ["Orders stream"]"#,
            r#"left out: Request settings are left out (store cookies: off). ["Documents / List documents"]"#,
            r#"kept, not used yet: Scripts are kept as they are, but Butter doesn't run scripts yet. ["Documents", "Create order"]"#,
        ]
    );
}

#[test]
fn errors() {
    let err = |text: &str| import::read(text, &Options::default()).unwrap_err();
    assert!(matches!(
        err(r#"{"_type": "export", "__export_format": 3, "resources": []}"#),
        ImportError::Invalid {
            source: Source::Workspace { version: 3 },
            ..
        }
    ));
    assert!(matches!(
        err(r#"{"info": {"name": "Empty"}, "item": []}"#),
        ImportError::Empty(Source::Collection { minor: 1 })
    ));
    assert!(matches!(
        err("type: collection.example.test/5.0\nname: Empty\ncollection: []\n"),
        ImportError::Empty(Source::Workspace { version: 5 })
    ));
    assert!(matches!(
        err("openapi: 3.1.0\n"),
        ImportError::NotRecognized
    ));
    assert!(matches!(err("just: yaml\n"), ImportError::NotRecognized));
}

// ----- Writing -----

/// A new collection made for `import`, read back.
fn written(
    import: &Import,
    format: Format,
    store: &MemoryStore,
) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    Collection::create(&root, "Shop", format).unwrap();
    let collection = Collection::open(&root).unwrap();
    let added = collection
        .add_import(Path::new(""), import, ImportSettings::Collection, store)
        .unwrap();
    assert_eq!(added.paths.len(), import.items.len());
    assert!(added.unstored.is_empty(), "{:?}", added.unstored);
    let reopened = Collection::open(&root).unwrap();
    assert!(reopened.problems.is_empty(), "{:?}", reopened.problems);
    (dir, reopened)
}

/// Every request of `import` and of `collection`, compared whole but for
/// the order number the collection gives them.
fn same_requests(import: &Import, collection: &Collection, format: Format) {
    let expected: Vec<&Request> = import.requests().collect();
    let got: Vec<Request> = collection
        .requests()
        .into_iter()
        .map(|(_, e)| Request {
            seq: None,
            ..e.request.clone()
        })
        .collect();
    assert_eq!(got.len(), expected.len(), "{format:?}");
    for (want, got) in expected.iter().zip(&got) {
        assert_eq!(*want, got, "{format:?}");
    }
}

fn folder_defaults<'a>(collection: &'a Collection, name: &str) -> &'a Defaults {
    collection
        .items
        .iter()
        .find_map(|n| match n {
            Node::Folder(f) if f.name == name => Some(&f.defaults),
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_collection_file_written_in_both_formats() {
    let import =
        Import::merge(vec![read("collection-v21.json"), read("environment.json")]).unwrap();
    for format in [Format::Butter, Format::Bru] {
        let store = MemoryStore::new();
        let (_dir, collection) = written(&import, format, &store);
        same_requests(&import, &collection, format);
        assert_eq!(
            collection.defaults,
            *import.defaults.as_ref().unwrap(),
            "{format:?}"
        );
        assert_eq!(
            *folder_defaults(&collection, "Users"),
            *folder(&import, "Users"),
            "{format:?}"
        );
        // The secret's value is in the store, not the file.
        let env = &collection.environments[0];
        assert_eq!(env.name, "Development");
        let token = env.variables.iter().find(|v| v.name == "token").unwrap();
        assert_eq!(*token, var("token", "", true), "{format:?}");
        assert_eq!(
            store.get("Development", "token").unwrap().as_deref(),
            Some("dev-token-123")
        );
        let file = fs::read_to_string(
            collection
                .root
                .join(collection.environment_file("Development")),
        )
        .unwrap();
        assert!(!file.contains("dev-token-123"), "{file}");
    }
}

#[test]
fn butter_collections_keep_scripts_beside_the_files() {
    let import = read("collection-v21.json");
    let store = MemoryStore::new();
    let (_dir, collection) = written(&import, Format::Butter, &store);
    let root = &collection.root;
    assert_eq!(
        fs::read_to_string(root.join("collection.pre.js")).unwrap(),
        "console.log('collection');\npm.sendRequest('https://shop.example.test/ping', () => {});\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("users/folder.test.js")).unwrap(),
        "test('ok', () => expect(res.status).to.equal(200));\n"
    );
    assert!(root.join("users/create-user.pre.js").is_file());
    assert!(root.join("users/create-user.test.js").is_file());
    assert!(!root.join("users/list-users.pre.js").exists());
}

#[test]
fn workspaces_written_in_both_formats() {
    for fixture in ["workspace-v4.json", "workspace-v5.yaml"] {
        let import = read(fixture);
        for format in [Format::Butter, Format::Bru] {
            let store = MemoryStore::new();
            let (_dir, collection) = written(&import, format, &store);
            same_requests(&import, &collection, format);
            assert_eq!(
                collection.defaults,
                *import.defaults.as_ref().unwrap(),
                "{fixture} {format:?}"
            );
            assert_eq!(
                *folder_defaults(&collection, "Documents"),
                *folder(&import, "Documents"),
                "{fixture} {format:?}"
            );
            let names: Vec<&str> = collection
                .environments
                .iter()
                .map(|e| e.name.as_str())
                .collect();
            assert_eq!(names, ["Local", "Production"]);
            let production = &collection.environments[1];
            assert!(
                production
                    .variables
                    .iter()
                    .all(|v| v.secret && v.value.is_empty())
            );
            for v in &import.environments[1].variables {
                assert_eq!(
                    store.get("Production", &v.name).unwrap().as_deref(),
                    Some(v.value.as_str())
                );
            }
        }
    }
}

#[test]
fn into_an_existing_collection_it_gets_a_folder_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("mine");
    Collection::create(&root, "Mine", Format::Butter).unwrap();
    let collection = Collection::open(&root).unwrap();
    collection.create_environment("Local").unwrap();
    let import = read("workspace-v5.yaml");
    let store = MemoryStore::new();
    let added = collection
        .add_import(Path::new(""), &import, ImportSettings::Folder, &store)
        .unwrap();
    assert_eq!(added.paths, [PathBuf::from("shop")]);
    // The name was taken.
    assert_eq!(added.environments, ["Local 2", "Production"]);
    let collection = Collection::open(&root).unwrap();
    assert_eq!(
        collection.defaults,
        Defaults::default(),
        "its own settings are untouched"
    );
    let shop = folder_defaults(&collection, "Shop");
    let mut expected = import.defaults.clone().unwrap();
    expected.auth = Auth::None;
    assert_eq!(*shop, expected);
    assert_eq!(collection.requests().len(), 2);
    let (parents, _) = &collection.requests()[0];
    assert_eq!(
        parents.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
        ["Shop", "Documents"]
    );
}

#[test]
fn environments_alone_are_added_to_a_collection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("mine");
    Collection::create(&root, "Mine", Format::Bru).unwrap();
    let collection = Collection::open(&root).unwrap();
    let store = MemoryStore::new();
    let added = collection
        .add_import(
            Path::new(""),
            &read("environment.json"),
            ImportSettings::Folder,
            &store,
        )
        .unwrap();
    assert!(added.paths.is_empty(), "{:?}", added.paths);
    assert_eq!(added.environments, ["Development"]);
    let collection = Collection::open(&root).unwrap();
    assert!(collection.items.is_empty(), "{:?}", collection.items);
    assert_eq!(
        collection.environments[0].variables[0],
        var("baseUrl", "http://localhost:8080/api", false)
    );
}

#[test]
fn the_level_of_each_note_is_shown_in_words() {
    assert_eq!(Level::Inactive.as_str(), "kept, not used yet");
}
