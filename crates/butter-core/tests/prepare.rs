//! Turning stored requests into requests ready to send.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::Collection;
use butter_core::http::ChallengeAuth;
use butter_core::prepare::{Context, PrepareError, Prepared, prepare};
use butter_core::secrets::{MemoryStore, SecretStore};
use butter_core::vars::{Issue, Variables};

fn shop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/collections/shop")
}

fn prepare_named(
    root: &Path,
    name: &str,
    environment: Option<&str>,
    secrets: &dyn SecretStore,
) -> Result<Prepared, PrepareError> {
    let collection = Collection::open(root).unwrap();
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
    let (folders, entry) = collection
        .requests()
        .into_iter()
        .find(|(_, r)| r.request.name == name)
        .unwrap_or_else(|| panic!("no request named {name}"));
    let env = environment.map(|e| collection.environment(e).unwrap());
    let vars = Variables::for_request(&collection, &folders, &entry.request, env, secrets);
    let context = Context {
        collection: &collection,
        folders: &folders,
        reach: butter_core::prepare::Reach::Everything,
    };
    prepare(&entry.request, context, &vars)
}

fn header<'a>(prepared: &'a Prepared, name: &str) -> Option<&'a str> {
    prepared
        .request
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// A collection in a temporary folder, from `(path, contents)` pairs.
fn collection(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bruno.json"), r#"{"name": "Test"}"#).unwrap();
    for (path, contents) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    dir
}

#[test]
fn headers_and_auth_come_from_the_collection_and_folders() {
    let prepared =
        prepare_named(&shop(), "List orders", Some("local"), &MemoryStore::new()).unwrap();
    let request = &prepared.request;
    assert_eq!(request.method, "GET");
    assert_eq!(request.url, "http://localhost:8080/orders?status=open");
    assert_eq!(
        request.headers,
        [
            ("Accept".to_owned(), "application/json".to_owned()),
            ("X-Team".to_owned(), "orders".to_owned()),
            ("Authorization".to_owned(), "Bearer {{token}}".to_owned()),
        ]
    );
    // The folder's bearer token comes from a runtime variable not set yet.
    assert_eq!(prepared.issues, [Issue::Missing("token".into())]);
    assert_eq!(request.body, b"");
}

#[test]
fn a_missing_variable_is_explained_where_it_is_used() {
    let prepared =
        prepare_named(&shop(), "List orders", Some("local"), &MemoryStore::new()).unwrap();
    assert_eq!(prepared.issue_places, [["the auth from Orders"]]);
    let collection = Collection::open(shop()).unwrap();
    assert_eq!(
        prepared.warnings(&collection, collection.environment("local")),
        ["{{token}} has no value in the auth from Orders. Send Log in to set it."]
    );
}

#[test]
fn a_variable_only_environments_set_asks_for_one() {
    let prepared = prepare_named(&shop(), "List orders", None, &MemoryStore::new()).unwrap();
    let mut collection = Collection::open(shop()).unwrap();
    let url = |collection: &Collection| prepared.warnings(collection, None)[0].clone();
    assert_eq!(
        prepared.warnings(&collection, None),
        [
            "{{baseUrl}} has no value in the URL, because no environment is chosen. It is set in local and Staging.",
            "{{token}} has no value in the auth from Orders. Send Log in to set it.",
        ]
    );
    assert!(prepared.needs_environment(&collection, None));
    assert!(!prepared.needs_environment(&collection, collection.environment("local")));

    // Many are not all named.
    let local = collection.environment("local").unwrap().clone();
    for name in ["Test", "QA", "Live"] {
        let environment = butter_core::model::Environment {
            name: name.to_owned(),
            ..local.clone()
        };
        collection.environments.push(environment);
    }
    let text = url(&collection);
    assert!(text.ends_with("local, Staging, Test and 2 more."), "{text}");

    // None has it: the advice is to add it.
    collection.environments.clear();
    assert_eq!(
        url(&collection),
        "{{baseUrl}} has no value in the URL. Add it to an environment or the collection's variables."
    );
    assert!(!prepared.needs_environment(&collection, None));
}

#[test]
fn a_request_can_turn_auth_off() {
    let prepared =
        prepare_named(&shop(), "Health check", Some("local"), &MemoryStore::new()).unwrap();
    assert_eq!(header(&prepared, "authorization"), None);
    assert_eq!(header(&prepared, "accept"), Some("application/json"));
    assert_eq!(prepared.issues, []);
}

#[test]
fn json_bodies_get_a_default_content_type() {
    let prepared =
        prepare_named(&shop(), "Create order", Some("local"), &MemoryStore::new()).unwrap();
    assert_eq!(prepared.request.method, "POST");
    assert_eq!(header(&prepared, "content-type"), Some("application/json"));
    let body: serde_json::Value = serde_json::from_slice(&prepared.request.body).unwrap();
    assert_eq!(body, serde_json::json!({"sku": "TPS-001", "qty": 3}));
}

#[test]
fn form_bodies_are_encoded_and_secrets_are_hidden_in_every_form() {
    let store = MemoryStore::new();
    store.set("Staging", "password", "p@ss word&\"x").unwrap();
    let prepared = prepare_named(&shop(), "Log in", Some("Staging"), &store).unwrap();
    let body = String::from_utf8(prepared.request.body.clone()).unwrap();
    assert_eq!(body, "username=ada&password=p%40ss+word%26%22x");
    assert_eq!(
        header(&prepared, "content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(
        butter_core::vars::mask_secrets(&body, &prepared.secrets, "•••"),
        "username=ada&password=•••"
    );
    for form in [
        "p@ss word&\"x",
        "p%40ss+word%26%22x",
        "p%40ss%20word%26%22x",
        "p@ss word&\\\"x",
    ] {
        assert!(
            prepared.secrets.contains(&form.to_owned()),
            "{form} missing"
        );
    }
}

#[test]
fn basic_auth_is_encoded_and_its_encoded_form_is_secret() {
    let dir = collection(&[
        (
            "collection.bru",
            "auth {\n  mode: basic\n}\n\nauth:basic {\n  username: ada\n  password: {{password}}\n}\n",
        ),
        (
            "environments/prod.bru",
            "vars {\n  host: http://h\n}\nvars:secret [\n  password\n]\n",
        ),
        ("me.bru", "get {\n  url: {{host}}/me\n  auth: inherit\n}\n"),
    ]);
    let store = MemoryStore::new();
    store.set("prod", "password", "hunter2").unwrap();
    let prepared = prepare_named(dir.path(), "me", Some("prod"), &store).unwrap();
    // base64("ada:hunter2")
    assert_eq!(
        header(&prepared, "authorization"),
        Some("Basic YWRhOmh1bnRlcjI=")
    );
    assert!(prepared.secrets.contains(&"hunter2".to_owned()));
    assert!(prepared.secrets.contains(&"YWRhOmh1bnRlcjI=".to_owned()));
}

#[test]
fn more_specific_headers_replace_others_whatever_their_case() {
    let dir = collection(&[
        (
            "collection.bru",
            "headers {\n  Accept: application/json\n  X-Keep: 1\n}\n",
        ),
        (
            "api/folder.bru",
            "meta {\n  name: API\n}\n\nheaders {\n  x-keep: 2\n}\n",
        ),
        (
            "api/page.bru",
            "get {\n  url: http://h/page\n}\n\nheaders {\n  accept: text/html\n  ~X-Off: no\n}\n",
        ),
    ]);
    let prepared = prepare_named(dir.path(), "page", None, &MemoryStore::new()).unwrap();
    assert_eq!(
        prepared.request.headers,
        [
            ("x-keep".to_owned(), "2".to_owned()),
            ("accept".to_owned(), "text/html".to_owned()),
        ]
    );
}

#[test]
fn path_parameters_fill_colon_segments() {
    let dir = collection(&[(
        "post.bru",
        "get {\n  url: http://h/users/:id/posts/:postId/:unknown?sort=:id#top\n}\n\nparams:path {\n  id: 42\n  postId: {{pid}}\n}\n\nvars:pre-request {\n  pid: 7\n}\n",
    )]);
    let prepared = prepare_named(dir.path(), "post", None, &MemoryStore::new()).unwrap();
    assert_eq!(
        prepared.request.url,
        "http://h/users/42/posts/7/:unknown?sort=:id#top"
    );
}

#[test]
fn multipart_bodies_include_files_from_the_collection() {
    let dir = collection(&[
        (
            "upload.bru",
            "post {\n  url: http://h/upload\n  body: multipartForm\n}\n\nbody:multipart-form {\n  label: @file(files/label.txt) @contentType(text/plain)\n  photos: @file(files/a.bin|files/b.bin)\n  note: {{note}}\n  ~skipped: no\n}\n\nvars:pre-request {\n  note: Left \"here\"\n}\n",
        ),
        ("files/label.txt", "LABEL"),
        ("files/a.bin", "AAA"),
        ("files/b.bin", "BBB"),
    ]);
    let prepared = prepare_named(dir.path(), "upload", None, &MemoryStore::new()).unwrap();
    let content_type = header(&prepared, "content-type").unwrap();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    let expected = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"label\"; filename=\"label.txt\"\r\nContent-Type: text/plain\r\n\r\nLABEL\r\n\
--{boundary}\r\nContent-Disposition: form-data; name=\"photos\"; filename=\"a.bin\"\r\nContent-Type: application/octet-stream\r\n\r\nAAA\r\n\
--{boundary}\r\nContent-Disposition: form-data; name=\"photos\"; filename=\"b.bin\"\r\nContent-Type: application/octet-stream\r\n\r\nBBB\r\n\
--{boundary}\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nLeft \"here\"\r\n\
--{boundary}--\r\n"
    );
    assert_eq!(String::from_utf8_lossy(&prepared.request.body), expected);
}

#[test]
fn a_missing_body_file_names_the_file() {
    let dir = collection(&[(
        "upload.bru",
        "post {\n  url: http://h/upload\n  body: file\n}\n\nbody:file {\n  file: @file(missing.png) @contentType(image/png)\n}\n",
    )]);
    let err = prepare_named(dir.path(), "upload", None, &MemoryStore::new()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "can't read the body file `missing.png`: it doesn't exist"
    );
}

#[test]
fn file_bodies_send_the_selected_file() {
    let dir = collection(&[
        (
            "upload.bru",
            "put {\n  url: http://h/upload\n  body: file\n}\n\nbody:file {\n  ~file: @file(other.png) @contentType(image/png)\n  file: @file(doc.pdf) @contentType(application/pdf)\n}\n",
        ),
        ("doc.pdf", "%PDF-1.7"),
    ]);
    let prepared = prepare_named(dir.path(), "upload", None, &MemoryStore::new()).unwrap();
    assert_eq!(prepared.request.body, b"%PDF-1.7");
    assert_eq!(header(&prepared, "content-type"), Some("application/pdf"));
}

#[test]
fn graphql_bodies_carry_the_query_and_variables() {
    let dir = collection(&[(
        "query.bru",
        "meta {\n  name: query\n  type: graphql\n}\n\npost {\n  url: http://h/graphql\n  body: graphql\n}\n\nbody:graphql {\n  query Order($id: ID!) { order(id: $id) { id } }\n}\n\nbody:graphql:vars {\n  {\"id\": \"{{orderId}}\"}\n}\n\nvars:pre-request {\n  orderId: 1043\n}\n",
    )]);
    let prepared = prepare_named(dir.path(), "query", None, &MemoryStore::new()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&prepared.request.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({
            "query": "query Order($id: ID!) { order(id: $id) { id } }",
            "variables": {"id": "1043"}
        })
    );

    let dir = collection(&[(
        "query.bru",
        "post {\n  url: http://h/graphql\n  body: graphql\n}\n\nbody:graphql {\n  { a }\n}\n\nbody:graphql:vars {\n  {not json\n}\n",
    )]);
    let err = prepare_named(dir.path(), "query", None, &MemoryStore::new()).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("the GraphQL variables are not valid JSON"),
        "{err}"
    );
}

#[test]
fn api_keys_go_in_a_header_or_the_query() {
    let dir = collection(&[
        (
            "header.bru",
            "get {\n  url: http://h/a\n  auth: apikey\n}\n\nauth:apikey {\n  key: X-API-Key\n  value: k1\n  placement: header\n}\n",
        ),
        (
            "query.bru",
            "get {\n  url: http://h/a?x=1#frag\n  auth: apikey\n}\n\nauth:apikey {\n  key: api key\n  value: a&b\n  placement: queryparams\n}\n",
        ),
    ]);
    let prepared = prepare_named(dir.path(), "header", None, &MemoryStore::new()).unwrap();
    assert_eq!(header(&prepared, "X-API-Key"), Some("k1"));
    let prepared = prepare_named(dir.path(), "query", None, &MemoryStore::new()).unwrap();
    assert_eq!(prepared.request.url, "http://h/a?x=1&api+key=a%26b#frag");
}

#[test]
fn unsupported_auth_is_reported() {
    let dir = collection(&[(
        "oauth.bru",
        "get {\n  url: http://h/a\n  auth: oauth2\n}\n\nauth:oauth2 {\n  grant_type: client_credentials\n}\n",
    )]);
    let err = prepare_named(dir.path(), "oauth", None, &MemoryStore::new()).unwrap_err();
    assert_eq!(err.to_string(), "`oauth2` auth is not supported yet");
}

#[test]
fn ntlm_credentials_wait_for_the_challenge() {
    let dir = collection(&[(
        "ntlm.bru",
        "get {\n  url: http://h/a\n  auth: ntlm\n}\n\nauth:ntlm {\n  username: ada\n  password: hunter2\n  domain: CORP\n}\n",
    )]);
    let prepared = prepare_named(dir.path(), "ntlm", None, &MemoryStore::new()).unwrap();
    assert_eq!(header(&prepared, "authorization"), None);
    assert_eq!(
        prepared.request.challenge,
        Some(ChallengeAuth::Ntlm {
            username: "ada".into(),
            password: "hunter2".into(),
            domain: "CORP".into()
        })
    );
    assert!(!format!("{:?}", prepared.request).contains("hunter2"));
}

#[test]
fn digest_credentials_wait_for_the_challenge() {
    let dir = collection(&[
        (
            "digest.bru",
            "get {\n  url: http://h/a\n  auth: digest\n}\n\nauth:digest {\n  username: ada\n  password: {{password}}\n}\n",
        ),
        ("environments/prod.bru", "vars:secret [\n  password\n]\n"),
    ]);
    let store = MemoryStore::new();
    store.set("prod", "password", "hunter2").unwrap();
    let prepared = prepare_named(dir.path(), "digest", Some("prod"), &store).unwrap();
    assert_eq!(header(&prepared, "authorization"), None);
    assert_eq!(
        prepared.request.challenge,
        Some(ChallengeAuth::Digest {
            username: "ada".into(),
            password: "hunter2".into()
        })
    );
    assert!(prepared.secrets.contains(&"hunter2".to_owned()));
    // Never printed by Debug, as in logs.
    assert!(!format!("{:?}", prepared.request).contains("hunter2"));
}

#[test]
fn wsse_sets_its_header() {
    let dir = collection(&[(
        "wsse.bru",
        "get {\n  url: http://h/a\n  auth: wsse\n}\n\nauth:wsse {\n  username: ada\n  password: hunter2\n}\n",
    )]);
    let prepared = prepare_named(dir.path(), "wsse", None, &MemoryStore::new()).unwrap();
    let wsse = header(&prepared, "X-WSSE").unwrap();
    assert!(
        wsse.starts_with("UsernameToken Username=\"ada\", PasswordDigest=\""),
        "{wsse}"
    );
    assert!(!wsse.contains("hunter2"));
}

#[test]
fn aws_signs_the_finished_request() {
    let dir = collection(&[(
        "aws.bru",
        "post {\n  url: https://sqs.eu-west-1.amazonaws.com/\n  body: json\n  auth: awsv4\n}\n\n\
         body:json {\n  {\"a\": 1}\n}\n\n\
         auth:awsv4 {\n  accessKeyId: AKID\n  secretAccessKey: shh\n  sessionToken: tok\n  service: sqs\n  region: eu-west-1\n  profileName: \n}\n",
    )]);
    let prepared = prepare_named(dir.path(), "aws", None, &MemoryStore::new()).unwrap();
    let authorization = header(&prepared, "authorization").unwrap();
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKID/"),
        "{authorization}"
    );
    assert!(authorization.contains("/eu-west-1/sqs/aws4_request, SignedHeaders=content-type;host;x-amz-date;x-amz-security-token, Signature="));
    assert_eq!(header(&prepared, "x-amz-security-token"), Some("tok"));
    assert!(header(&prepared, "x-amz-date").is_some());
    assert!(!format!("{:?}", prepared.request.headers).contains("shh"));
}
