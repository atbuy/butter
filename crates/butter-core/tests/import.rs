//! Importing cURL commands and HAR files, and writing what was imported
//! into collections of both formats.

use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format, Node};
use butter_core::import::har::{self, Kind};
use butter_core::import::{self, Dialect, ImportError, Item, Level, Options, Source};
use butter_core::model::{
    About, Auth, Body, FormPart, KeyValue, Method, PartValue, Request, RequestKind,
};

fn curl(text: &str) -> import::Import {
    import::read(text, &Options::default()).unwrap_or_else(|e| panic!("{e}"))
}

fn only(import: &import::Import) -> Request {
    let requests: Vec<&Request> = import.requests().collect();
    assert_eq!(requests.len(), 1, "{requests:#?}");
    requests[0].clone()
}

fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

fn messages(import: &import::Import, level: Level) -> Vec<String> {
    import
        .report
        .notes()
        .into_iter()
        .filter(|n| n.level == level)
        .map(|n| n.message.clone())
        .collect()
}

// ----- cURL -----

#[test]
fn a_command_copied_from_a_browser() {
    let import = curl(
        "curl 'https://api.shop.test/v1/orders?page=2' \\\n  -H 'accept: application/json' \\\n  -H 'authorization: Bearer abc' \\\n  -H 'content-type: application/json' \\\n  --data-raw '{\"item\":3}' \\\n  --compressed",
    );
    assert_eq!(import.source, Source::Curl(Dialect::Posix));
    let r = only(&import);
    assert_eq!(r.name, "POST /v1/orders");
    assert_eq!(r.method, Some(Method::Post));
    assert_eq!(r.url, "https://api.shop.test/v1/orders?page=2");
    assert_eq!(r.query, [KeyValue::new("page", "2")]);
    assert_eq!(r.body, Body::Json("{\"item\":3}".into()));
    assert_eq!(
        r.auth,
        Auth::Bearer {
            token: "abc".into()
        }
    );
    // Butter sends these itself: from the JSON body and the auth.
    assert_eq!(header(&r, "content-type"), None);
    assert_eq!(header(&r, "authorization"), None);
    assert_eq!(header(&r, "accept"), Some("application/json"));
    assert_eq!(header(&r, "accept-encoding"), Some("gzip, deflate, br"));
    assert!(import.report.is_empty(), "{}", import.report.to_text());
}

#[test]
fn form_data_and_get() {
    let r = only(&curl("curl -d 'a=1' -d 'b=x+y%21' https://x.test/f"));
    assert_eq!(r.method, Some(Method::Post));
    assert_eq!(
        r.body,
        Body::Form(vec![KeyValue::new("a", "1"), KeyValue::new("b", "x y!")])
    );
    assert_eq!(header(&r, "content-type"), None);

    let r = only(&curl(
        "curl -G https://x.test/s -d q=rust --data-urlencode 'tag=a b&c'",
    ));
    assert_eq!(r.method, Some(Method::Get));
    assert_eq!(r.url, "https://x.test/s?q=rust&tag=a+b%26c");
    assert_eq!(r.body, Body::None);
    assert_eq!(r.query.len(), 2);
}

#[test]
fn bodies_are_sent_as_curl_sends_them() {
    // No Content-Type: curl sends a form type, even for JSON.
    let r = only(&curl("curl https://x.test -d '{\"a\":1}'"));
    assert_eq!(r.body, Body::Text("{\"a\":1}".into()));
    assert_eq!(
        header(&r, "content-type"),
        Some("application/x-www-form-urlencoded")
    );

    // --json sets both headers.
    let r = only(&curl("curl https://x.test --json '{\"a\":1}'"));
    assert_eq!(r.body, Body::Json("{\"a\":1}".into()));
    assert_eq!(header(&r, "accept"), Some("application/json"));
    assert_eq!(header(&r, "content-type"), None);

    // A Content-Type with a charset is kept, since Butter's own has none.
    let r = only(&curl(
        "curl https://x.test -H 'Content-Type: application/json; charset=utf-8' -d '[1]'",
    ));
    assert_eq!(r.body, Body::Json("[1]".into()));
    assert_eq!(
        header(&r, "content-type"),
        Some("application/json; charset=utf-8")
    );

    let r = only(&curl(
        "curl https://x.test -H 'Content-Type: text/xml' -d '<a/>'",
    ));
    assert_eq!(r.body, Body::Xml("<a/>".into()));
    assert_eq!(header(&r, "content-type"), Some("text/xml"));
}

#[test]
fn graphql_bodies() {
    let r = only(&curl(
        r#"curl https://x.test/graphql -H 'content-type: application/json' --data-raw '{"query":"{ me { id } }","variables":{"a":1}}'"#,
    ));
    assert_eq!(r.kind, RequestKind::GraphQl);
    assert_eq!(
        r.body,
        Body::GraphQl {
            query: "{ me { id } }".into(),
            variables: "{\n  \"a\": 1\n}".into()
        }
    );
    // With an operation name it stays JSON, so nothing is lost.
    let r = only(&curl(
        r#"curl https://x.test/graphql -H 'content-type: application/json' -d '{"query":"q","operationName":"Me"}'"#,
    ));
    assert_eq!(r.kind, RequestKind::Http);
    assert!(matches!(r.body, Body::Json(_)));
}

#[test]
fn files() {
    let import = curl("curl -F 'photo=@me.jpg;type=image/jpeg' -F name=Ada https://x.test/up");
    let r = only(&import);
    assert_eq!(
        r.body,
        Body::Multipart(vec![
            FormPart {
                name: "photo".into(),
                value: PartValue::Files(vec![PathBuf::from("me.jpg")]),
                content_type: Some("image/jpeg".into()),
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "name".into(),
                value: PartValue::Text("Ada".into()),
                content_type: None,
                enabled: true,
                about: About::default(),
            },
        ])
    );
    assert!(import.report.is_complete());
    assert_eq!(
        messages(&import, Level::Changed).len(),
        1,
        "relative path noted"
    );

    let r = only(&curl(
        "curl --data-binary @/tmp/body.bin -H 'Content-Type: application/octet-stream' https://x.test",
    ));
    let Body::File(files) = &r.body else {
        panic!("{:?}", r.body)
    };
    assert_eq!(files[0].path, Path::new("/tmp/body.bin"));
    assert_eq!(files[0].content_type, None);

    let r = only(&curl("curl -T /tmp/report.csv https://x.test/up"));
    assert_eq!(r.method, Some(Method::Put));
    assert!(matches!(r.body, Body::File(_)));

    let import = curl("curl -d @- https://x.test");
    assert!(!import.report.is_complete());
}

#[test]
fn auth_options() {
    assert_eq!(
        only(&curl("curl --digest -u ada:secret https://x.test")).auth,
        Auth::Digest {
            username: "ada".into(),
            password: "secret".into()
        }
    );
    assert_eq!(
        only(&curl("curl --ntlm -u 'CORP\\ada:pw' https://x.test")).auth,
        Auth::Ntlm {
            username: "ada".into(),
            password: "pw".into(),
            domain: "CORP".into()
        }
    );
    assert_eq!(
        only(&curl("curl -u ada:pw https://x.test")).auth,
        Auth::Basic {
            username: "ada".into(),
            password: "pw".into()
        }
    );
    // An Authorization header with Basic credentials becomes Basic auth.
    let r = only(&curl(
        "curl -H 'Authorization: Basic YWRhOnB3' https://x.test",
    ));
    assert_eq!(
        r.auth,
        Auth::Basic {
            username: "ada".into(),
            password: "pw".into()
        }
    );
    assert_eq!(r.headers, [] as [butter_core::model::KeyValue; 0]);
    // Other schemes stay as headers.
    let r = only(&curl("curl -H 'Authorization: Token xyz' https://x.test"));
    assert_eq!(r.auth, Auth::Inherit);
    assert_eq!(header(&r, "authorization"), Some("Token xyz"));
    assert_eq!(
        only(&curl(
            "curl --aws-sigv4 'aws:amz:eu-west-1:s3' -u AKID:SECRET https://x.test"
        ))
        .auth,
        Auth::AwsV4 {
            access_key_id: "AKID".into(),
            secret_access_key: "SECRET".into(),
            session_token: String::new(),
            service: "s3".into(),
            region: "eu-west-1".into(),
            profile_name: String::new(),
        }
    );
}

#[test]
fn other_options() {
    let r = only(&curl(
        "curl -sSLk -A 'Bot/1' -e https://from.test -b 'a=1; b=2' -r 0-99 -I example.test/page",
    ));
    assert_eq!(r.method, Some(Method::Head));
    assert_eq!(r.url, "http://example.test/page");
    assert_eq!(header(&r, "user-agent"), Some("Bot/1"));
    assert_eq!(header(&r, "referer"), Some("https://from.test"));
    assert_eq!(header(&r, "cookie"), Some("a=1; b=2"));
    assert_eq!(header(&r, "range"), Some("bytes=0-99"));

    let r = only(&curl("curl -XPATCH -HX-Trace:on https://x.test"));
    assert_eq!(r.method, Some(Method::Patch));
    assert_eq!(header(&r, "x-trace"), Some("on"));
}

#[test]
fn reports_what_it_leaves_out() {
    let import = curl(
        "curl -s -k --retry 3 --unix-socket /run/x.sock --frobnicate https://x.test -b cookies.txt",
    );
    let lost = messages(&import, Level::Lost);
    assert!(lost.iter().any(|m| m.contains("--unix-socket")), "{lost:?}");
    assert!(lost.iter().any(|m| m.contains("--frobnicate")), "{lost:?}");
    assert!(lost.iter().any(|m| m.contains("cookies.txt")), "{lost:?}");
    let skipped = messages(&import, Level::Skipped);
    assert!(skipped.iter().any(|m| m.starts_with("`-s`")), "{skipped:?}");
    assert!(skipped.iter().any(|m| m.starts_with("`-k`")), "{skipped:?}");
    assert!(
        skipped.iter().any(|m| m.starts_with("`--retry`")),
        "{skipped:?}"
    );
    assert!(!import.report.is_complete());
    let note = import.report.notes().into_iter().next().unwrap();
    assert_eq!(note.places, ["GET /"]);
    // The value of --retry wasn't taken for a URL.
    assert_eq!(import.requests().count(), 1);
}

#[test]
fn several_commands_and_variables() {
    let import = curl(
        "# Two calls\n$ curl -H \"Authorization: Bearer $TOKEN\" \"$BASE/users\"\ncurl https://x.test/a https://x.test/b && echo done",
    );
    let requests: Vec<&Request> = import.requests().collect();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].url, "{{process.env.BASE}}/users");
    assert_eq!(
        requests[0].auth,
        Auth::Bearer {
            token: "{{process.env.TOKEN}}".into()
        }
    );
    assert_eq!(requests[1].url, "https://x.test/a");
    assert_eq!(requests[2].url, "https://x.test/b");
    assert!(messages(&import, Level::Changed)[0].contains("`TOKEN`, `BASE`"));
    assert!(messages(&import, Level::Skipped)[0].contains("`echo`"));
}

#[test]
fn windows_shells() {
    let import = curl(
        "curl ^\"https://x.test/api?a=1^&b=2^\" ^\n  -H ^\"content-type: application/json^\" ^\n  --data-raw ^\"^{^\\^\"id^\\^\":1^}^\"",
    );
    assert_eq!(import.source, Source::Curl(Dialect::Cmd));
    let r = only(&import);
    assert_eq!(r.url, "https://x.test/api?a=1&b=2");
    assert_eq!(r.body, Body::Json("{\"id\":1}".into()));

    let import = curl("curl.exe -X PUT `\n  'https://x.test/it''s' `\n  -H \"X-Key: $env:KEY\"");
    assert_eq!(import.source, Source::Curl(Dialect::PowerShell));
    let r = only(&import);
    assert_eq!(r.method, Some(Method::Put));
    assert_eq!(r.url, "https://x.test/it's");
    assert_eq!(header(&r, "x-key"), Some("{{process.env.KEY}}"));
}

#[test]
fn errors() {
    assert!(matches!(
        import::read("curl 'https://x.test", &Options::default()),
        Err(ImportError::Invalid { .. })
    ));
    assert_eq!(
        import::read("curl -s", &Options::default()),
        Err(ImportError::Empty(Source::Curl(Dialect::Posix)))
    );
    assert_eq!(
        import::read("wget https://x.test", &Options::default()),
        Err(ImportError::NotRecognized)
    );
    let import = curl("curl -X PURGE https://x.test");
    assert_eq!(only(&import).method, Some(Method::Get));
    assert!(!import.report.is_complete());
}

// ----- HAR -----

fn har_text() -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/import/browser.har"),
    )
    .unwrap()
}

fn folder<'a>(import: &'a import::Import, name: &str) -> &'a [Item] {
    import
        .items
        .iter()
        .find_map(|i| match i {
            Item::Folder { name: n, items, .. } if n == name => Some(items.as_slice()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no folder {name}"))
}

fn request<'a>(items: &'a [Item], name: &str) -> &'a Request {
    items
        .iter()
        .find_map(|i| match i {
            Item::Request(r, _) if r.name == name => Some(&**r),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no request {name}"))
}

#[test]
fn har_overview() {
    let overview = har::overview(&har_text()).unwrap();
    assert_eq!(overview.total, 10);
    assert_eq!(
        overview.hosts,
        [
            ("api.shop.test".to_owned(), 6),
            ("cdn.shop.test".to_owned(), 2),
            ("shop.test".to_owned(), 1)
        ]
    );
    assert_eq!(
        overview.kinds,
        [
            (Kind::Fetch, 5),
            (Kind::Document, 1),
            (Kind::Script, 1),
            (Kind::Image, 2),
            (Kind::WebSocket, 1)
        ]
    );
}

#[test]
fn har_everything() {
    let import = import::read(&har_text(), &Options::default()).unwrap();
    assert_eq!(import.source, Source::Har);
    let names: Vec<&str> = import.items.iter().map(Item::name).collect();
    assert_eq!(names, ["shop.test", "cdn.shop.test", "api.shop.test"]);
    assert_eq!(import.counts(), (7, 3));

    let page = request(folder(&import, "shop.test"), "GET /");
    // Pseudo-headers gone; zstd taken out of Accept-Encoding.
    assert_eq!(
        page.headers,
        [
            KeyValue::new("accept", "text/html"),
            KeyValue::new("accept-encoding", "gzip, deflate, br"),
            KeyValue::new("user-agent", "TestBrowser/1.0"),
        ]
    );

    let api = folder(&import, "api.shop.test");
    assert_eq!(api.len(), 4, "the repeated GET is imported once");
    let products = request(api, "GET /v1/products");
    assert_eq!(
        products.auth,
        Auth::Bearer {
            token: "tok-123".into()
        }
    );
    assert_eq!(
        products.headers,
        [KeyValue::new("Accept", "application/json")]
    );
    assert_eq!(products.query.len(), 2);

    let order = request(api, "POST /v1/orders");
    assert_eq!(
        order.body,
        Body::Json("{\"product\":7,\"quantity\":2}".into())
    );
    assert_eq!(order.headers, [] as [butter_core::model::KeyValue; 0]);

    let login = request(api, "POST /login");
    assert_eq!(
        login.body,
        Body::Form(vec![
            KeyValue::new("user", "ada"),
            KeyValue::new("password", "p@ss word")
        ])
    );

    let avatar = request(api, "PUT /v1/avatar");
    assert!(
        avatar.headers.is_empty(),
        "the browser's boundary is dropped"
    );
    assert_eq!(
        avatar.body,
        Body::Multipart(vec![
            FormPart {
                name: "caption".into(),
                value: PartValue::Text("Me, smiling".into()),
                content_type: None,
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "image".into(),
                value: PartValue::Files(vec![PathBuf::from("me.png")]),
                content_type: Some("image/png".into()),
                enabled: true,
                about: About::default(),
            },
        ])
    );

    let text = import.report.to_text();
    assert!(
        !import.report.is_complete(),
        "the uploaded file's contents are lost"
    );
    for expected in [
        "HAR files don't hold uploaded files",
        "WebSocket connections were left out",
        "data:, blob:",
        "Responses and timings",
        "1 repeat left out",
        "zstd",
    ] {
        assert!(text.contains(expected), "{expected} missing from\n{text}");
    }
}

#[test]
fn har_filters() {
    let options = Options {
        hosts: vec!["api.shop.test".into()],
        kinds: vec![Kind::Fetch, Kind::Document],
        address: None,
    };
    let import = import::read(&har_text(), &options).unwrap();
    // One host: no folders.
    let names: Vec<&str> = import.items.iter().map(Item::name).collect();
    assert_eq!(
        names,
        [
            "GET /v1/products",
            "POST /v1/orders",
            "POST /login",
            "PUT /v1/avatar"
        ]
    );
    let text = import.report.to_text();
    assert!(
        text.contains(
            "4 requests of other kinds left out by the filter (script 1, image 2, websocket 1)"
        ),
        "{text}"
    );
    assert!(text.contains("1 request to other hosts"), "{text}");

    let none = Options {
        kinds: vec![Kind::Font],
        ..Options::default()
    };
    assert_eq!(
        import::read(&har_text(), &none),
        Err(ImportError::Empty(Source::Har))
    );
}

#[test]
fn har_errors() {
    let err = import::read("{\"log\": {\"entries\": [{]}}", &Options::default()).unwrap_err();
    let ImportError::Invalid { source, message } = err else {
        panic!()
    };
    assert_eq!(source, Source::Har);
    assert!(message.starts_with("line 1, column"), "{message}");
}

// ----- Writing -----

fn written(format: Format) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    Collection::create(&root, "Shop", format).unwrap();
    let collection = Collection::open(&root).unwrap();
    let import = import::read(&har_text(), &Options::default()).unwrap();
    let made = collection.add_items(Path::new(""), &import.items).unwrap();
    assert_eq!(made.len(), 3);
    let reopened = Collection::open(&root).unwrap();
    assert!(reopened.problems.is_empty(), "{:?}", reopened.problems);
    (dir, reopened)
}

fn same_request(a: &Request, b: &Request) {
    assert_eq!(a.name, b.name);
    assert_eq!(a.method, b.method);
    assert_eq!(a.url, b.url);
    assert_eq!(a.query, b.query);
    assert_eq!(a.headers, b.headers);
    assert_eq!(a.body, b.body);
    assert_eq!(a.auth, b.auth);
    assert_eq!(a.kind, b.kind);
}

#[test]
fn writes_both_formats_without_losing_anything() {
    let import = import::read(&har_text(), &Options::default()).unwrap();
    let expected: Vec<&Request> = import.requests().collect();
    for format in [Format::Butter, Format::Bru] {
        let (_dir, collection) = written(format);
        let got: Vec<&Request> = collection
            .requests()
            .into_iter()
            .map(|(_, e)| &e.request)
            .collect();
        assert_eq!(got.len(), expected.len(), "{format:?}");
        for (a, b) in expected.iter().zip(&got) {
            same_request(a, b);
        }
        // Folders keep the archive's order, requests within them too.
        let names: Vec<&str> = collection
            .items
            .iter()
            .map(|n| match n {
                Node::Folder(f) => f.name.as_str(),
                Node::Request(r) => r.request.name.as_str(),
            })
            .collect();
        assert_eq!(
            names,
            ["shop.test", "cdn.shop.test", "api.shop.test"],
            "{format:?}"
        );
    }
}

#[test]
fn adds_next_to_what_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("c");
    Collection::create(&root, "C", Format::Butter).unwrap();
    let collection = Collection::open(&root).unwrap();
    collection.create_request(Path::new(""), "GET /").unwrap();
    let collection = Collection::open(&root).unwrap();

    let import = curl(
        "curl https://x.test/\ncurl -X POST https://x.test/graphql --json '{\"query\":\"{a}\"}'",
    );
    let made = collection.add_items(Path::new(""), &import.items).unwrap();
    assert_eq!(
        made,
        [
            PathBuf::from("get-2.butter"),
            PathBuf::from("post-graphql.butter")
        ]
    );
    let collection = Collection::open(&root).unwrap();
    let seqs: Vec<Option<u32>> = collection
        .requests()
        .iter()
        .map(|(_, e)| e.request.seq)
        .collect();
    assert_eq!(seqs, [Some(1), Some(2), Some(3)]);
    let graphql = &collection.requests()[2].1.request;
    assert_eq!(graphql.kind, RequestKind::GraphQl);
}

#[test]
fn adding_to_a_missing_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("c");
    Collection::create(&root, "C", Format::Bru).unwrap();
    let collection = Collection::open(&root).unwrap();
    assert!(collection.add_items(Path::new("missing"), &[]).is_err());
}
