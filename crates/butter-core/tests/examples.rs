//! Examples going from one format to another: converting a collection,
//! importing files that have them, and exporting them again.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format, ImportSettings, RequestFile};
use butter_core::export;
use butter_core::import::{self, Import, Item, Options};
use butter_core::model::{
    Body, ContentKind, Example, ExampleRequest, ExampleResponse, KeyValue, Method,
};
use butter_core::secrets::MemoryStore;

/// As a web framework writes it from its code: schemas, few examples.
const DESCRIPTION: &str = r##"
openapi: 3.1.0
info: { title: Shop, version: 1.0.0 }
paths:
  /orders/{order_id}:
    get:
      tags: [orders]
      summary: Get order
      parameters:
        - { name: order_id, in: path, required: true, schema: { type: integer }, example: 7 }
      responses:
        "200":
          description: Successful Response
          headers:
            X-Total: { schema: { type: integer }, example: 3 }
            X-Later: { schema: { type: string } }
          content:
            application/json:
              schema: { $ref: "#/components/schemas/Order" }
        "404":
          description: Not found
          content:
            application/json:
              example: { detail: "No order 7" }
        "422":
          description: Validation Error
          content:
            application/json:
              examples:
                missing: { summary: Missing field, value: { detail: missing } }
                wrong: { description: "Not a number", value: { detail: wrong } }
        "5XX":
          description: |
            Something went wrong on the server, and it isn't known what: try the same request again later.
components:
  schemas:
    Order:
      type: object
      properties:
        id: { type: integer, readOnly: true, example: 7 }
        secret: { type: string, writeOnly: true }
        sku: { type: string, example: TPS-001 }
"##;

fn read(text: &str) -> Import {
    import::read(text, &Options::default()).unwrap_or_else(|e| panic!("{e}"))
}

/// The examples of the first request found.
fn first(items: &[Item]) -> &[Example] {
    match &items[0] {
        Item::Folder { items, .. } => first(items),
        Item::Request(_, examples) => examples,
    }
}

fn names(examples: &[Example]) -> Vec<(&str, Option<u16>)> {
    examples
        .iter()
        .map(|e| (e.name.as_str(), e.response.status))
        .collect()
}

/// A new collection holding an import.
fn written(root: &Path, import: &Import, format: Format) -> Collection {
    Collection::create(root, "Shop", format).unwrap();
    let collection = Collection::open(root).unwrap();
    collection
        .add_import(
            Path::new(""),
            import,
            ImportSettings::Collection,
            &MemoryStore::new(),
        )
        .unwrap();
    open(root)
}

fn open(root: &Path) -> Collection {
    let collection = Collection::open(root).unwrap();
    assert!(collection.problems.is_empty(), "{:?}", collection.problems);
    collection
}

/// The examples of the collection's only request.
fn stored(collection: &Collection) -> Vec<Example> {
    let requests = collection.requests();
    let [(_, entry)] = requests.as_slice() else {
        panic!("{} requests", requests.len());
    };
    let examples = request_file(collection).examples().unwrap();
    let listed: Vec<_> = entry.examples.iter().map(|e| e.name.as_str()).collect();
    let read: Vec<_> = examples.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(listed, read);
    examples
}

fn request_file(collection: &Collection) -> RequestFile {
    let path = collection.requests()[0].1.path.clone();
    RequestFile::open(collection.root.join(path)).unwrap()
}

#[test]
fn an_api_description_gives_an_example_for_each_response() {
    let import = read(DESCRIPTION);
    let examples = first(&import.items);
    assert_eq!(
        names(examples),
        [
            ("Successful Response", Some(200)),
            ("Not found", Some(404)),
            ("Missing field", Some(422)),
            ("wrong", Some(422)),
            ("Internal Server Error", Some(500)),
        ]
    );
    let good = &examples[0];
    assert_eq!(good.description.as_deref(), Some("Made from the schema."));
    // What only the server sets is there, what is only sent to it isn't.
    assert_eq!(
        good.response.body,
        "{\n  \"id\": 7,\n  \"sku\": \"TPS-001\"\n}"
    );
    assert_eq!(
        good.response.headers,
        [
            KeyValue::new("Content-Type", "application/json"),
            KeyValue::new("X-Total", "3")
        ]
    );
    assert_eq!(good.request.method, Some(Method::Get));
    assert_eq!(good.request.url, "{{baseUrl}}/orders/:order_id");
    assert_eq!(good.request.path_params, [KeyValue::new("order_id", "7")]);
    let missing = &examples[1];
    assert_eq!(missing.description, None);
    assert_eq!(missing.response.reason, "Not Found");
    assert_eq!(missing.response.content, ContentKind::Json);
    assert_eq!(examples[3].description.as_deref(), Some("Not a number"));
    let last = &examples[4];
    assert!(
        last.description
            .as_deref()
            .unwrap()
            .starts_with("Something went")
    );
    assert_eq!(last.response.body, "");
    assert!(import.report.is_complete());
}

#[test]
fn swagger_2_responses_too() {
    let import = read(
        r#"{ "swagger": "2.0", "info": { "title": "Shop" }, "produces": ["application/json"],
        "paths": { "/orders": { "get": { "responses": {
            "200": { "description": "All orders", "schema": { "type": "array", "items": { "type": "string" } } },
            "404": { "description": "None", "examples": { "text/plain": "nothing here" } },
            "202": { "description": "Taken", "schema": {} },
            "default": { "description": "" } } } } } }"#,
    );
    let examples = first(&import.items);
    assert_eq!(
        names(examples),
        [
            ("All orders", Some(200)),
            ("None", Some(404)),
            ("Taken", Some(202)),
            ("Default response", None)
        ]
    );
    assert_eq!(examples[0].response.body, "[\n  \"Example\"\n]");
    assert_eq!(examples[1].response.content, ContentKind::Text);
    assert_eq!(examples[1].response.body, "nothing here");
    assert_eq!(examples[2].response.body, "");
    assert_eq!(examples[2].description, None);
}

#[test]
fn imported_examples_are_written_and_converted_in_every_format() {
    let import = read(DESCRIPTION);
    let wanted = first(&import.items);
    let formats = [Format::Butter, Format::Bru, Format::OpenCollection];
    for from in formats {
        for to in formats.into_iter().filter(|to| *to != from) {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("shop");
            let collection = written(&root, &import, from);
            assert_eq!(stored(&collection), wanted, "{from:?}");
            let conversion = collection.convert(to, None).unwrap();
            assert!(conversion.report.is_complete(), "{from:?} to {to:?}");
            let store = MemoryStore::new();
            conversion.apply(&store, &store).unwrap();
            let collection = open(&root);
            assert_eq!(collection.format, to);
            assert_eq!(stored(&collection), wanted, "{from:?} to {to:?}");
            let beside: Vec<PathBuf> = fs::read_dir(root.join("orders"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.to_string_lossy().ends_with(".examples.toml"))
                .collect();
            assert_eq!(beside.len(), usize::from(to == Format::Butter));
        }
    }
}

#[test]
fn what_an_example_loses_is_said() {
    let import = read(DESCRIPTION);
    let dir = tempfile::tempdir().unwrap();
    let collection = written(&dir.path().join("a"), &import, Format::Butter);
    let mut file = request_file(&collection);
    let mut quotes = file.examples().unwrap().remove(0);
    quotes.name = "Quotes".to_owned();
    quotes.response.body = "'''".to_owned();
    file.insert_example(0, &quotes).unwrap();
    file.save().unwrap();
    let beside = file.examples_path();
    let text = fs::read_to_string(&beside).unwrap();
    let text = text.replacen("[example.response]\n", "[example.response]\ntime = 12\n", 1);
    fs::write(&beside, text).unwrap();
    let report = open(&collection.root)
        .convert(Format::Bru, None)
        .unwrap()
        .report;
    let notes: Vec<&str> = report.notes().iter().map(|n| n.message.as_str()).collect();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(
        notes
            .iter()
            .any(|n| n.ends_with("carried over: response.time."))
    );
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("The example Quotes isn't carried over: "))
    );

    // An import into a `.bru` collection says it as well.
    let Item::Folder {
        name,
        defaults,
        items,
    } = &import.items[0]
    else {
        panic!()
    };
    let Item::Request(request, examples) = &items[0] else {
        panic!()
    };
    let mut examples = examples.clone();
    examples.insert(1, quotes);
    let import = Import {
        items: vec![Item::Folder {
            name: name.clone(),
            defaults: defaults.clone(),
            items: vec![Item::Request(request.clone(), examples)],
        }],
        ..import.clone()
    };
    let root = dir.path().join("b");
    Collection::create(&root, "Shop", Format::Bru).unwrap();
    let added = Collection::open(&root)
        .unwrap()
        .add_import(
            Path::new(""),
            &import,
            ImportSettings::Collection,
            &MemoryStore::new(),
        )
        .unwrap();
    assert_eq!(added.examples_left_out.len(), 1);
    assert_eq!(added.examples_left_out[0].0, "orders / Get order / Quotes");
    assert_eq!(stored(&open(&root)).len(), 5);
}

#[test]
fn a_newer_description_adds_new_responses_and_keeps_edits() {
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        let older = DESCRIPTION.replace(
            "        \"404\":\n          description: Not found\n          content:\n            application/json:\n              example: { detail: \"No order 7\" }\n",
            "",
        );
        assert_ne!(older, DESCRIPTION);
        let root = dir.path().join("shop");
        let collection = written(&root, &read(&older), format);
        let mut file = request_file(&collection);
        let mut mine = file.examples().unwrap().remove(0);
        mine.name = "My order".to_owned();
        mine.response.body = "{}".to_owned();
        file.set_example(0, &mine).unwrap();
        file.save().unwrap();

        let update = || {
            open(&root)
                .add_import(
                    Path::new(""),
                    &read(DESCRIPTION),
                    ImportSettings::Folder,
                    &MemoryStore::new(),
                )
                .unwrap()
                .sync
                .expect("an update")
        };
        let synced = update();
        assert_eq!((synced.added, synced.examples), (0, 1), "{format:?}");
        let examples = stored(&open(&root));
        assert_eq!(examples[0], mine);
        assert_eq!(examples.len(), 5);
        assert_eq!(examples[4].name, "Not found");
        assert_eq!(update().examples, 0, "nothing new the second time");
    }
}

fn exported(collection: &Collection, format: export::Format) -> export::Exported {
    export::export(
        collection,
        None,
        &export::Options::new(format),
        &MemoryStore::new(),
    )
    .unwrap()
}

#[test]
fn exported_examples_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut import = read(DESCRIPTION);
    let Item::Folder { items, .. } = &mut import.items[0] else {
        panic!()
    };
    let Item::Request(_, examples) = &mut items[0] else {
        panic!()
    };
    examples.push(Example {
        name: "As a page".to_owned(),
        description: None,
        request: ExampleRequest {
            method: Some(Method::Post),
            url: "{{baseUrl}}/orders/9?full=1".to_owned(),
            query: vec![KeyValue::new("full", "1")],
            path_params: Vec::new(),
            headers: Vec::new(),
            body: Body::Json("{\n  \"a\": 1\n}".to_owned()),
        },
        response: ExampleResponse {
            status: Some(200),
            reason: "OK".to_owned(),
            headers: vec![KeyValue::new("Content-Type", "text/html")],
            content: ContentKind::Html,
            body: "<p>\n  Order\n</p>".to_owned(),
        },
    });
    let wanted = first(&import.items).to_vec();
    let collection = written(&dir.path().join("shop"), &import, Format::Butter);

    let out = exported(&collection, export::Format::Collection);
    let back = read(&out.text);
    let theirs = first(&back.items);
    let without_notes: Vec<Example> = wanted
        .iter()
        .map(|e| Example {
            description: None,
            ..e.clone()
        })
        .collect();
    assert_eq!(theirs, without_notes);

    // A plain value is JSON too.
    let mut file = request_file(&collection);
    let mut plain = wanted[1].clone();
    plain.response.body = "5".to_owned();
    file.set_example(1, &plain).unwrap();
    file.save().unwrap();
    let out = exported(&open(&collection.root), export::Format::OpenApi);
    assert!(out.text.contains("value: 5\n"), "{}", out.text);
    file.set_example(1, &wanted[1]).unwrap();
    file.save().unwrap();

    // A description keeps the responses, not the requests that gave them,
    // and each status together.
    let out = exported(&collection, export::Format::OpenApi);
    let back = read(&out.text);
    let theirs = first(&back.items);
    assert_eq!(
        names(theirs),
        [
            ("Successful Response", Some(200)),
            ("Not found", Some(404)),
            ("Missing field", Some(422)),
            ("wrong", Some(422)),
            ("Internal Server Error", Some(500)),
        ],
        "{}",
        out.text
    );
    for (a, b) in theirs.iter().zip(&wanted) {
        assert_eq!(a.description, b.description, "{}", a.name);
        assert_eq!(a.response, b.response, "{}", a.name);
    }
    assert!(out.text.contains("text/html"), "{}", out.text);
}
