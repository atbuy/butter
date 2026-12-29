//! Writing whole requests, in every format.

use std::fs;
use std::path::Path;

use butter_core::collection::{Collection, Format, RequestFile};
use butter_core::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, FormPart, KeyValue, Method, PartValue, Request,
    RequestKind,
};

fn bodies() -> Vec<Body> {
    vec![
        Body::None,
        Body::Json("{\n  \"a\": \"{{b}}\",\n  \"list\": [\n    1\n  ]\n}".into()),
        Body::Text("  first line\n\nlast }".into()),
        Body::Xml("<a>\n  <b/>\n</a>".into()),
        Body::Form(vec![KeyValue::new("a", "1"), KeyValue::new("b", "x y")]),
        Body::Multipart(vec![
            FormPart {
                name: "text".into(),
                value: PartValue::Text("hello".into()),
                content_type: None,
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "file".into(),
                value: PartValue::Files(vec!["data/a.txt".into()]),
                content_type: Some("text/csv".into()),
                enabled: true,
                about: About::default(),
            },
        ]),
        Body::GraphQl {
            query: "query {\n  me { id }\n}".into(),
            variables: "{\"a\": 1}".into(),
        },
        Body::File(vec![BodyFile {
            path: "data/a.txt".into(),
            content_type: None,
            enabled: true,
        }]),
    ]
}

fn request(n: usize, body: Body) -> Request {
    Request {
        name: format!("Request {n}: \"quoted\""),
        kind: if matches!(body, Body::GraphQl { .. }) {
            RequestKind::GraphQl
        } else {
            RequestKind::Http
        },
        method: Some(Method::Post),
        url: "{{base}}/orders/:id?limit=10".into(),
        query: vec![KeyValue::new("limit", "10")],
        path_params: vec![KeyValue::new("id", "7")],
        headers: vec![KeyValue::new("Accept", "application/json")],
        body,
        auth: Auth::ApiKey {
            key: "X-Key".into(),
            value: "{{key}}".into(),
            placement: ApiKeyPlacement::Header,
        },
        vars_post_response: vec![KeyValue::new("order", "res.body.id")],
        docs: Some("# What\n\nCreates one.".into()),
        ..Request::default()
    }
}

#[test]
fn a_request_reads_back_as_it_was_written() {
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        Collection::create(&root, "Shop", format).unwrap();
        for (n, body) in bodies().into_iter().enumerate() {
            let wanted = request(n, body.clone());
            let collection = Collection::open(&root).unwrap();
            let path = collection
                .add_request(Path::new(""), &wanted)
                .unwrap_or_else(|err| panic!("{format:?} {body:?}: {err}"));
            let collection = Collection::open(&root).unwrap();
            assert!(collection.problems.is_empty(), "{:?}", collection.problems);
            let mut read = RequestFile::open(root.join(&path)).unwrap().request();
            read.seq = None;
            assert_eq!(read, wanted, "{format:?}");

            // Into another kind of body and back, changing nothing else.
            for other in bodies() {
                let mut file = RequestFile::open(root.join(&path)).unwrap();
                let mut next = file.request();
                let changed = request(n, other);
                (next.body, next.kind) = (changed.body, changed.kind);
                file.save_request(&next)
                    .unwrap_or_else(|err| panic!("{format:?} {next:?}: {err}"));
                assert_eq!(
                    RequestFile::open(root.join(&path)).unwrap().request(),
                    next,
                    "{format:?}"
                );
            }
            let mut file = RequestFile::open(root.join(&path)).unwrap();
            let mut back = file.request();
            (back.body, back.kind) = (wanted.body.clone(), wanted.kind);
            file.save_request(&back).unwrap();
            assert_eq!(RequestFile::open(root.join(&path)).unwrap().request(), back);
        }
    }
}

#[test]
fn scripts_are_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    Collection::create(&root, "Shop", Format::Bru).unwrap();
    let mut wanted = request(1, Body::None);
    wanted.script_pre_request = Some("steal()".into());
    wanted.tests = Some("steal()".into());
    let collection = Collection::open(&root).unwrap();
    let path = root.join(collection.add_request(Path::new(""), &wanted).unwrap());
    assert!(!fs::read_to_string(&path).unwrap().contains("steal"));
    let mut file = RequestFile::open(&path).unwrap();
    wanted.url = "{{base}}/other".into();
    (wanted.query, wanted.path_params) = (Vec::new(), Vec::new());
    wanted.seq = file.request().seq;
    file.save_request(&wanted).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("/other") && !text.contains("steal"), "{text}");
}
