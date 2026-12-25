//! What parameters are for: read, written and kept in the three formats.

use std::fs;
use std::path::Path;

use butter_core::bru::Document;
use butter_core::collection::{Collection, Format, ImportSettings, RequestFile};
use butter_core::model::{About, Body, KeyValue, Request};
use butter_core::secrets::MemoryStore;
use butter_core::url_params::query_from_url;
use butter_core::{export, import};

fn about(description: &str) -> About {
    About {
        description: description.to_owned(),
        ..About::default()
    }
}

/// What the file holds once saved.
fn saved(rf: &mut RequestFile) -> String {
    rf.save().unwrap();
    fs::read_to_string(rf.path()).unwrap()
}

/// Writes `text` as `name` and opens it.
fn file(dir: &Path, name: &str, text: &str) -> RequestFile {
    let path = dir.join(name);
    fs::write(&path, text).unwrap();
    RequestFile::open(path).unwrap()
}

const BRU: &str = "meta {
  name: Search
  type: http
  seq: 1
}

get {
  url: https://example.test/search?q=mug&limit=20
  body: none
  auth: none
}

params:query {
  @description('''Words to look for''')
  q: mug
  @description(\"Note: at most 50\")
  @custom
  limit: 20
}

headers {
  @description('''
    Which language:
      en or el
  ''')
  Accept-Language: en
  ~X-Off: 1
}
";

#[test]
fn a_bru_file_s_descriptions_are_read_and_not_taken_for_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let request = file(dir.path(), "a.bru", BRU).request();
    let names: Vec<&str> = request.query.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["q", "limit"]);
    assert_eq!(request.query[0].about, about("Words to look for"));
    assert_eq!(request.query[1].about, about("Note: at most 50"));
    assert_eq!(request.headers.len(), 2);
    assert_eq!(
        request.headers[0].about,
        about("Which language:\n  en or el")
    );
    assert_eq!(request.headers[1].about, About::default());
}

#[test]
fn bru_annotations_round_trip_byte_for_byte() {
    for text in [
        BRU.to_owned(),
        BRU.replace('\n', "\r\n"),
        // Above nothing, not an annotation, never closed.
        "headers {\n  @description('x')\n\n  a: 1\n  @b: 2\n  @description('''\n  c: 3\n  @last\n}\n"
            .to_owned(),
    ] {
        assert_eq!(Document::parse(&text).unwrap().to_string(), text);
    }
    let doc = Document::parse("headers {\n  @b: 2\n  @c(d: 1\n}\n").unwrap();
    let keys: Vec<&str> = doc
        .block("headers")
        .and_then(|b| b.as_dict())
        .unwrap()
        .entries()
        .map(butter_core::bru::Entry::key)
        .collect();
    assert_eq!(keys[0], "@b");
}

#[test]
fn removing_a_bru_parameter_takes_its_description_along() {
    let dir = tempfile::tempdir().unwrap();
    let mut rf = file(dir.path(), "a.bru", BRU);
    let mut request = rf.request();
    request.query.remove(0);
    rf.set_request(&request);
    let text = saved(&mut rf);
    assert!(
        text.contains(
            "params:query {\n  @description(\"Note: at most 50\")\n  @custom\n  limit: 20\n}"
        ),
        "{text}"
    );
}

#[test]
fn every_description_reads_back_in_every_format() {
    let texts = [
        "Plain",
        "It's: 'quoted'",
        "say \"hi\" \\ there",
        "Don't say \"hi\" \\ or \\n",
        "two\nlines",
        "with ''' and \\' inside\nand more",
        "ends with )",
        "",
    ];
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("a.bru", BRU),
        ("a.butter", "name = \"A\"\nmethod = \"GET\"\nurl = \"x\"\n"),
        (
            "a.yml",
            "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: x\n",
        ),
    ] {
        let mut rf = file(dir.path(), name, text);
        let mut request = rf.request();
        for wanted in texts {
            let pair = KeyValue {
                about: about(wanted),
                ..KeyValue::new("a", "1")
            };
            let blank = KeyValue::new("b", "2");
            request.query = vec![pair.clone(), blank.clone()];
            request.headers = vec![blank, pair.clone()];
            request.vars_pre_request = vec![pair];
            rf.set_request(&request);
            let text = saved(&mut rf);
            let back = file(dir.path(), name, &text).request();
            assert_eq!(back.query, request.query, "{text}");
            assert_eq!(back.headers, request.headers, "{text}");
            assert_eq!(back.vars_pre_request, request.vars_pre_request, "{text}");
        }
    }
}

/// A parameter with all there is to say about it.
fn limit() -> KeyValue {
    KeyValue {
        about: About {
            description: "The most to return.".to_owned(),
            kind: "integer".to_owned(),
            required: true,
        },
        ..KeyValue::new("limit", "20")
    }
}

#[test]
fn butter_files_keep_types_and_required() {
    let dir = tempfile::tempdir().unwrap();
    let start = "name = \"A\"\nmethod = \"GET\"\nurl = \"x\"\n";
    let mut rf = file(dir.path(), "a.butter", start);
    let request = Request {
        query: vec![limit()],
        ..rf.request()
    };
    rf.set_request(&request);
    let text = saved(&mut rf);
    let line = "{ name = \"limit\", value = \"20\", type = \"integer\", required = true, description = \"The most to return.\" },";
    assert!(text.contains(line), "{text}");
    assert_eq!(file(dir.path(), "a.butter", &text).request(), request);
}

#[test]
fn converting_loses_no_description() {
    for to in [Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("collection.butter"), "name = \"Shop\"\n").unwrap();
        let mut rf = file(
            &root,
            "a.butter",
            "name = \"A\"\norder = 1\nmethod = \"GET\"\nurl = \"https://x.test?limit=20\"\n",
        );
        let request = Request {
            query: vec![limit()],
            ..rf.request()
        };
        rf.set_request(&request);
        rf.save().unwrap();
        let store = MemoryStore::new();
        let conversion = Collection::open(&root).unwrap().convert(to, None).unwrap();
        assert!(
            conversion.report.notes().is_empty(),
            "{:?}",
            conversion.report.notes()
        );
        conversion.apply(&store, &store).unwrap();
        let file = if to == Format::Bru { "a.bru" } else { "a.yml" };
        let text = fs::read_to_string(root.join(file)).unwrap();
        assert!(
            text.contains("Integer, required. The most to return."),
            "{text}"
        );
    }
}

#[test]
fn editing_the_url_keeps_descriptions() {
    let q = KeyValue {
        about: about("Words"),
        ..KeyValue::new("q", "mug")
    };
    let existing = [q.clone(), limit()];
    // Renamed in place.
    let now = query_from_url(&existing, "x?query=mug&limit=20");
    assert_eq!(now[0].about, q.about);
    // One gone: the other keeps its own.
    let now = query_from_url(&existing, "x?limit=5");
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].about, limit().about);
    // Swapped, or others altogether: none gets another's.
    let now = query_from_url(&existing, "x?limit=20&q=mug");
    assert_eq!(now[0].about, limit().about);
    assert_eq!(now[1].about, q.about);
    let now = query_from_url(&existing, "x?page=1&size=2");
    assert!(now.iter().all(|p| p.about.is_empty()));
    // A new one has none.
    let now = query_from_url(&existing, "x?new=1&q=a&limit=5");
    assert_eq!(now[0].about, About::default());
    assert_eq!(now[1].about, q.about);
}

// ----- OpenAPI -----

const API: &str = r#"openapi: 3.1.0
info: { title: Shop, version: '1' }
servers: [{ url: 'http://localhost:9/v1', description: local }]
paths:
  /products/{id}:
    get:
      tags: [products]
      summary: Get product
      parameters:
        - { name: id, in: path, required: true, description: The product., schema: { type: integer }, example: 7 }
        - name: sort
          in: query
          description: What comes first
          schema: { anyOf: [{ $ref: '#/components/schemas/Sort' }, { type: 'null' }] }
        - { name: tags, in: query, schema: { type: array, items: { type: string } }, example: [a, b] }
        - { name: X-Trace, in: header, description: "Note: shown in the logs.", schema: { type: string, format: uuid } }
  /orders:
    post:
      tags: [orders]
      summary: Create order
      description: Takes the stock right away.
      requestBody:
        content:
          application/json:
            schema: { $ref: '#/components/schemas/Order' }
  /photos:
    post:
      tags: [products]
      summary: Add photo
      requestBody:
        content:
          multipart/form-data:
            schema:
              type: object
              required: [image]
              properties:
                image: { type: string, format: binary, description: PNG or JPEG. }
                caption: { type: string, description: Shown below it. }
components:
  schemas:
    Sort: { type: string, enum: [price, name] }
    Order:
      type: object
      required: [lines]
      properties:
        id: { type: integer, readOnly: true }
        lines:
          type: array
          description: What to order.
          items:
            type: object
            required: [sku]
            properties:
              sku: { type: string, description: 'The product, as `a|b`.' }
              quantity: { type: integer, description: "How many.\nAt least 1." }
        note: { type: [string, 'null'] }
        parent: { $ref: '#/components/schemas/Order' }
"#;

fn read(text: &str) -> import::Import {
    import::read(text, &import::Options::default()).unwrap()
}

fn find<'a>(requests: impl IntoIterator<Item = &'a Request>, name: &str) -> Request {
    let request = requests.into_iter().find(|r| r.name == name);
    Request {
        seq: None,
        ..request.unwrap().clone()
    }
}

fn full(description: &str, kind: &str, required: bool) -> About {
    About {
        description: description.to_owned(),
        kind: kind.to_owned(),
        required,
    }
}

const ORDER_DOCS: &str = "Takes the stock right away.

| Field | Type | Description |
| --- | --- | --- |
| `lines` | array of object, required | What to order. |
| `lines[].sku` | string, required | The product, as `a\\|b`. |
| `lines[].quantity` | integer | How many. At least 1. |
| `note` | string |  |
| `parent` | object |  |
";

#[test]
fn an_api_description_says_what_parameters_and_fields_are_for() {
    let import = read(API);
    let get = find(import.requests(), "Get product");
    assert_eq!(
        get.path_params[0].about,
        full("The product.", "integer", true)
    );
    let query: Vec<&About> = get.query.iter().map(|p| &p.about).collect();
    assert_eq!(
        query,
        [
            &full("What comes first. One of `price`, `name`.", "string", false),
            &full("", "array of string", false),
        ]
    );
    assert_eq!(
        get.headers[0].about,
        full("Note: shown in the logs.", "string (uuid)", false)
    );
    let order = find(import.requests(), "Create order");
    assert_eq!(order.docs.as_deref(), Some(ORDER_DOCS));
    let Body::Multipart(parts) = find(import.requests(), "Add photo").body else {
        panic!()
    };
    assert_eq!(parts[0].about, full("PNG or JPEG.", "file", true));
    assert_eq!(parts[1].about, full("Shown below it.", "string", false));
}

/// A new collection made from [`API`].
fn imported(dir: &Path, format: Format, text: &str) -> Collection {
    let root = dir.join("shop");
    let store = MemoryStore::new();
    Collection::create(&root, "Shop", format).unwrap();
    Collection::open(&root)
        .unwrap()
        .add_import(
            Path::new(""),
            &read(text),
            ImportSettings::Collection,
            &store,
        )
        .unwrap();
    Collection::open(&root).unwrap()
}

#[test]
fn an_exported_description_reads_back_the_same_from_every_format() {
    let want = read(API);
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        let collection = imported(dir.path(), format, API);
        let exported = export::export(
            &collection,
            None,
            &export::Options::new(export::Format::OpenApi),
            &MemoryStore::new(),
        )
        .unwrap();
        // The table goes back into the body's schema.
        assert!(!exported.text.contains("| Field |"), "{}", exported.text);
        assert!(
            exported
                .text
                .contains("description: Takes the stock right away.\n"),
            "{}",
            exported.text
        );
        let back = read(&exported.text);
        for request in want.requests() {
            let request = find([request], &request.name);
            let got = find(back.requests(), &request.name);
            assert_eq!(got, request, "{format:?}\n{}", exported.text);
        }
    }
}

#[test]
fn importing_again_fills_in_descriptions_and_keeps_the_user_s() {
    // As an import made before descriptions were kept, or an API that had
    // none then.
    let bare: String = API
        .lines()
        .filter(|l| !l.trim_start().starts_with("description: What comes first"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace("description: The product., ", "");
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        let collection = imported(dir.path(), format, &bare);
        let path = |collection: &Collection, name: &str| {
            let requests = collection.requests();
            let (_, entry) = requests
                .iter()
                .find(|(_, e)| e.request.name == name)
                .unwrap();
            collection.root.join(&entry.path)
        };
        let edit = |name: &str, change: &dyn Fn(&mut Request)| {
            let mut file = RequestFile::open(path(&collection, name)).unwrap();
            let mut request = file.request();
            change(&mut request);
            file.set_request(&request);
            file.save().unwrap();
        };
        edit("Get product", &|r| {
            r.path_params[0].about = about("Mine");
            r.path_params[0].value = "8".into();
            r.query[0].about = About::default();
        });
        edit("Create order", &|r| {
            r.docs = Some("Takes the stock right away.\n".into());
        });
        let update = |text: &str| {
            let collection = Collection::open(&collection.root).unwrap();
            let store = MemoryStore::new();
            collection
                .add_import(Path::new(""), &read(text), ImportSettings::Folder, &store)
                .unwrap()
                .sync
                .unwrap()
        };
        let synced = update(API);
        assert_eq!(synced.described, 2, "{format:?}");
        assert_eq!(synced.news(), "descriptions added to 2 requests");
        let now = Collection::open(&collection.root).unwrap();
        let requests: Vec<Request> = now
            .requests()
            .iter()
            .map(|(_, e)| e.request.clone())
            .collect();
        let get = find(&requests, "Get product");
        assert_eq!(get.path_params[0].about, about("Mine"));
        assert_eq!(get.path_params[0].value, "8");
        assert!(
            get.query[0]
                .about
                .description
                .starts_with("What comes first.")
        );
        let order = find(&requests, "Create order");
        assert_eq!(order.docs.as_deref(), Some(ORDER_DOCS));
        // Nothing left to add, and docs written by hand stay.
        assert_eq!(update(API).news(), "nothing new");
        edit("Create order", &|r| r.docs = Some("Mine\n".into()));
        assert_eq!(update(API).described, 0);
    }
}

#[test]
fn a_type_is_read_back_from_text_only_when_it_is_one() {
    for text in [
        "Integer, required. Most.",
        "String or array of integer.",
        "Required.",
    ] {
        let about = About::from_text(text);
        assert!(!about.kind.is_empty() || about.required, "{text}");
        assert_eq!(about.as_text(), text);
    }
    for text in [
        "integer. Most",
        "Words. More",
        "Integer",
        "",
        "String (a b). x",
        ".",
    ] {
        assert_eq!(About::from_text(text), about(text));
    }
}

#[test]
fn form_fields_an_example_leaves_out_are_there_turned_off() {
    let example = "            example: { caption: Front }\n            schema:\n              type: object\n              required: [image]";
    let text = API.replace(
        "            schema:\n              type: object\n              required: [image]",
        example,
    );
    let text = text.replace(
        "image: {",
        "album: { type: integer }\n                image: {",
    );
    let Body::Multipart(parts) = find(read(&text).requests(), "Add photo").body else {
        panic!()
    };
    let parts: Vec<(&str, bool)> = parts.iter().map(|p| (p.name.as_str(), p.enabled)).collect();
    assert_eq!(
        parts,
        [("album", false), ("image", true), ("caption", true)]
    );
}

/// A collection with a description everywhere one can be.
const EVERYWHERE: &str = r#"name = "Everywhere"
method = "POST"
url = "https://shop.test/orders/:id?limit=20"

params = [
  { name = "limit", value = "20", type = "integer", required = true, description = "The most.\n\nNo more than \"100\"." },
  { name = "page", value = "2", enabled = false, description = "Starts at 1." },
]
path_params = [
  { name = "id", value = "7", type = "integer" },
]
headers = [
  { name = "X-Trace", value = "a", description = "Shown in the logs." },
]

[body]
type = "multipart"
content = [
  { name = "note", value = "hi", required = true, description = "On the slip." },
  { name = "photo", files = ["a.png"], description = "A picture." },
]
"#;

#[test]
fn collection_files_and_workspaces_keep_descriptions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    Collection::create(&root, "Shop", Format::Butter).unwrap();
    fs::write(root.join("everywhere.butter"), EVERYWHERE).unwrap();
    let form = EVERYWHERE
        .replace("\"Everywhere\"", "\"Form\"")
        .replace("\"multipart\"", "\"form\"")
        .replace(
            "  { name = \"photo\", files = [\"a.png\"], description = \"A picture.\" },\n",
            "",
        );
    fs::write(root.join("form.butter"), form).unwrap();
    let collection = Collection::open(&root).unwrap();
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
    let whole = |r: &Request| (r.query.clone(), r.path_params.clone(), r.headers.clone());
    for format in [export::Format::Collection, export::Format::Workspace] {
        let exported = export::export(
            &collection,
            None,
            &export::Options::new(format),
            &MemoryStore::new(),
        )
        .unwrap();
        let back = read(&exported.text);
        for (_, entry) in collection.requests() {
            let ours = &entry.request;
            let theirs = find(back.requests(), &ours.name);
            let mut headers = theirs.headers.clone();
            headers.retain(|h| h.name != "Content-Type");
            let theirs = Request { headers, ..theirs };
            assert_eq!(whole(&theirs), whole(ours), "{format:?}\n{}", exported.text);
            match (&theirs.body, &ours.body) {
                (Body::Multipart(theirs), Body::Multipart(ours)) => {
                    let abouts = |parts: &[butter_core::model::FormPart]| -> Vec<About> {
                        parts.iter().map(|p| p.about.clone()).collect()
                    };
                    assert_eq!(abouts(theirs), abouts(ours), "{format:?}");
                }
                (theirs, ours) => assert_eq!(theirs, ours, "{format:?}"),
            }
        }
    }
}

#[test]
fn a_collection_file_s_examples_leave_descriptions_to_the_request() {
    let import = read(
        r#"{
  "info": { "name": "Shop", "schema": "https://schema.example.test/json/collection/v2.1.0/collection.json" },
  "variable": [{ "key": "size", "value": "20", "description": "Rows on a page." }],
  "item": [{
    "name": "List",
    "request": {
      "method": "GET",
      "url": {
        "raw": "https://shop.test/items?limit=20",
        "query": [{ "key": "limit", "value": "20", "description": { "content": "(Required) The most.", "type": "text/plain" } }]
      },
      "header": [{ "key": "X-Trace", "value": "a", "description": null }]
    },
    "response": [{
      "name": "Some",
      "originalRequest": {
        "method": "GET",
        "url": {
          "raw": "https://shop.test/items?limit=20",
          "query": [{ "key": "limit", "value": "20", "description": "(Required) The most." }]
        }
      },
      "code": 200,
      "header": [{ "key": "Location", "value": "/a", "description": "Where." }],
      "body": "{}"
    }]
  }]
}"#,
    );
    let request = import.requests().next().unwrap();
    assert_eq!(request.query[0].about, full("The most.", "", true));
    assert!(request.headers[0].about.is_empty());
    let vars = &import.defaults.as_ref().unwrap().vars_pre_request;
    assert_eq!(vars[0].about, about("Rows on a page."));
    let import::Item::Request(_, examples) = &import.items[0] else {
        panic!()
    };
    assert!(examples[0].request.query[0].about.is_empty());
    assert!(examples[0].response.headers[0].about.is_empty());
}

#[test]
fn descriptions_with_no_place_are_reported() {
    let messages = |report: &import::Report| -> Vec<String> {
        report.notes().iter().map(|n| n.message.clone()).collect()
    };
    let environment = read(
        r#"{ "name": "local", "values": [{ "key": "a", "value": "1", "description": "One." }] }"#,
    );
    assert_eq!(
        messages(&environment.report),
        ["Descriptions of environment variables are left out."]
    );

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    Collection::create(&root, "Shop", Format::Butter).unwrap();
    fs::create_dir(root.join("orders")).unwrap();
    fs::write(
        root.join("orders/folder.butter"),
        "name = \"Orders\"\n\nvars = [\n  { name = \"size\", value = \"20\", description = \"Rows.\" },\n]\n",
    )
    .unwrap();
    let exported = export::export(
        &Collection::open(&root).unwrap(),
        None,
        &export::Options::new(export::Format::Workspace),
        &MemoryStore::new(),
    )
    .unwrap();
    assert_eq!(
        messages(&exported.report),
        ["Descriptions of variables are left out: the format has no place for them."]
    );
}
