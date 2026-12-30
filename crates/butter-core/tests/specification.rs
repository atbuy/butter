//! Remembering a collection's API description, comparing responses with
//! it, and finding what no test covers.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format, ImportSettings};
use butter_core::http::Response;
use butter_core::import::{self, Options};
use butter_core::local::LocalSettings;
use butter_core::secrets::MemoryStore;
use butter_core::specification::sync::{self, Changes};
use butter_core::specification::{
    Covered, Field, Missing, Operation, Outline, Remembered, Specification, Specifications, files,
    forget, remember,
};

const V30: &str = r#"
openapi: 3.0.3
info: {title: Shop, version: "1"}
servers: [{url: "https://api.shop.test/{stage}/v1", variables: {stage: {default: live}}}]
paths:
  /orders:
    post:
      operationId: createOrder
      responses:
        "201":
          description: Created
          headers:
            X-Total: {required: true, schema: {type: integer}}
          content: {application/json: {schema: {$ref: '#/components/schemas/Order'}}}
        4XX: {description: Wrong}
  /orders/{id}:
    parameters: [{name: id, in: path, required: true, schema: {type: string}}]
    get:
      responses:
        "200": {$ref: '#/components/responses/Order'}
        "404": {description: None}
        default: {description: Other}
  /orders/recent:
    get: {responses: {"200": {description: Recent}}}
components:
  responses:
    Order: {description: One, content: {application/json: {schema: {$ref: '#/components/schemas/Order'}}}}
  schemas:
    Order:
      type: object
      required: [id, total]
      properties:
        id: {type: integer}
        total: {type: number, minimum: 0, exclusiveMinimum: true}
        note: {type: string, nullable: true}
        items: {type: array, items: {$ref: '#/components/schemas/Item'}}
    Item: {type: object, required: [sku], properties: {sku: {type: string}}}
    Unused: {type: string}
"#;

const V31: &str = r#"
openapi: 3.1.0
info: {title: Shop, version: "1"}
paths:
  /orders:
    post:
      responses:
        "201":
          description: Created
          headers:
            X-Total: {required: true, schema: {type: integer}}
          content: {application/json: {schema: {$ref: '#/components/schemas/Order'}}}
components:
  schemas:
    Order:
      type: object
      required: [id, total]
      properties:
        id: {type: integer}
        total: {type: number, exclusiveMinimum: 0}
        note: {type: [string, "null"]}
        items: {type: array, items: {$ref: '#/components/schemas/Item'}}
    Item: {type: object, required: [sku], properties: {sku: {type: string}}}
"#;

const V20: &str = r##"{
  "swagger": "2.0", "info": {"title": "Shop", "version": "1"}, "basePath": "/v1",
  "produces": ["application/json"],
  "paths": {"/orders": {"post": {"responses": {"201": {
    "description": "Created",
    "headers": {"X-Total": {"type": "integer"}},
    "schema": {"$ref": "#/definitions/Order"}}}}}},
  "definitions": {
    "Order": {"type": "object", "required": ["id", "total"], "properties": {
      "id": {"type": "integer"},
      "total": {"type": "number", "minimum": 0, "exclusiveMinimum": true},
      "note": {"type": "string", "x-nullable": true},
      "items": {"type": "array", "items": {"$ref": "#/definitions/Item"}}}},
    "Item": {"type": "object", "required": ["sku"], "properties": {"sku": {"type": "string"}}}
  }
}"##;

fn read(text: &str) -> Specification {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("api.yaml");
    fs::write(&file, text).unwrap();
    Specification::read(&file).unwrap()
}

fn response(status: u16, headers: &[(&str, &str)], body: &str) -> Response {
    Response {
        version: "HTTP/1.1".into(),
        status,
        reason: String::new(),
        headers: headers
            .iter()
            .map(|(n, v)| ((*n).into(), (*v).into()))
            .collect(),
        body: body.into(),
        encoded_size: body.len(),
        decode_error: None,
    }
}

fn problems(specification: &Specification, name: &str, response: &Response) -> Vec<String> {
    let operation = specification.operation(name).unwrap();
    specification
        .check(&operation, response)
        .problems
        .iter()
        .map(|p| format!("{} {}", p.place, p.text()))
        .collect()
}

const JSON: (&str, &str) = ("Content-Type", "application/json; charset=utf-8");

#[test]
fn a_wrong_response_names_the_field_in_every_version() {
    for (version, text) in [("3.0", V30), ("3.1", V31), ("2.0", V20)] {
        let specification = read(text);
        let check = |response| problems(&specification, "POST /orders", &response);
        assert_eq!(
            check(response(
                201,
                &[JSON, ("x-total", "3")],
                r#"{"id": 1, "total": 0.1, "note": null, "items": [{"sku": "a"}]}"#,
            )),
            [""; 0],
            "{version}"
        );
        assert_eq!(
            check(response(
                201,
                &[JSON, ("X-Total", "many")],
                r#"{"total": 0, "note": 3, "items": [{"sku": "a"}, {"sku": 5}, {"sku": 6}]}"#,
            )),
            [
                r#"res.headers.x-total expected a whole number, got "many""#,
                "res.body.id is missing",
                "res.body.total expected more than 0, got 0",
                if version == "3.1" {
                    "res.body.note expected text or null, got 3"
                } else {
                    "res.body.note expected text, got 3"
                },
                "res.body.items[1].sku expected text, got 5 (and 1 more like it)",
            ],
            "{version}"
        );
        assert_eq!(
            check(response(200, &[JSON], "{}"))[0].split(':').next(),
            Some("res.status expected a documented status"),
            "{version}"
        );
        assert_eq!(
            check(response(
                201,
                &[("Content-Type", "text/html"), ("x-total", "1")],
                "<p>"
            )),
            ["res.headers.content-type expected application/json, got text/html"],
            "{version}"
        );
        assert_eq!(
            check(response(201, &[JSON, ("x-total", "1")], "")),
            ["res.body expected application/json, got an empty body"],
            "{version}"
        );
        assert!(
            check(response(201, &[JSON, ("x-total", "1")], "{"))[0]
                .starts_with("res.body expected JSON, but it can't be read"),
            "{version}"
        );
    }
}

#[test]
fn statuses_fall_back_to_ranges_and_default() {
    let specification = read(V30);
    let of = |name, status| {
        let operation = specification.operation(name).unwrap();
        let checked = specification.check(&operation, &response(status, &[], ""));
        (checked.response, checked.problems.len())
    };
    assert_eq!(of("createOrder", 422), (Some("4XX".into()), 0));
    assert_eq!(of("createOrder", 500), (None, 1));
    assert_eq!(of("GET /orders/{x}", 500), (Some("default".into()), 0));
    // The header the 201 requires.
    assert_eq!(of("createOrder", 201), (Some("201".into()), 2));
}

#[test]
fn requests_find_their_operation() {
    let specification = read(V30);
    for (method, url, path) in [
        ("GET", "{{baseUrl}}/orders/:id", Some("/orders/{id}")),
        (
            "get",
            "{{baseUrl}}/orders/{{order}}?x=1",
            Some("/orders/{id}"),
        ),
        ("GET", "{{baseUrl}}/orders/42", Some("/orders/{id}")),
        ("GET", "{{baseUrl}}/orders/recent", Some("/orders/recent")),
        (
            "GET",
            "https://api.shop.test/live/v1/orders/42",
            Some("/orders/{id}"),
        ),
        (
            "GET",
            "http://localhost:8080/shop/orders/42",
            Some("/orders/{id}"),
        ),
        ("POST", "{{host}}/orders/", Some("/orders")),
        ("DELETE", "{{baseUrl}}/orders/42", None),
        ("GET", "{{baseUrl}}/orders", None),
        ("GET", "{{baseUrl}}", None),
    ] {
        let found = specification.operation_for(method, url);
        assert_eq!(found.map(|o| o.path), path, "{method} {url}");
    }
}

#[test]
fn an_excerpt_has_what_its_operation_refers_to() {
    let specification = read(V30);
    let operation = specification.operation("GET /orders/{id}").unwrap();
    let excerpt = specification.excerpt(&operation);
    for part in [
        "/orders/{id}",
        "parameters:",
        "responses:",
        "Order:",
        "Item:",
        "sku:",
    ] {
        assert!(excerpt.contains(part), "no {part}:\n{excerpt}");
    }
    for part in ["Unused", "recent", "post:"] {
        assert!(!excerpt.contains(part), "{part}:\n{excerpt}");
    }
}

#[test]
fn what_is_in_other_files_is_a_note() {
    let specification = read(
        "openapi: 3.0.0\npaths:\n  /a:\n    get:\n      responses:\n        '200': {description: A, content: {application/json: {schema: {$ref: 'https://x.test/a.json'}}, text/csv: {schema: {type: string}}}}\n",
    );
    let operation = specification.operation("GET /a").unwrap();
    let checked = specification.check(&operation, &response(200, &[JSON], "{}"));
    assert!(checked.matches());
    assert!(
        checked.notes[0].contains("isn't read"),
        "{:?}",
        checked.notes
    );
    let checked = specification.check(
        &operation,
        &response(200, &[("Content-Type", "text/csv")], "a,b"),
    );
    assert!(checked.notes[0].contains("not JSON"), "{:?}", checked.notes);
}

/// A folder with `openapi.yaml` and a collection made from it in `shop`.
fn imported(format: Format) -> (tempfile::TempDir, Collection, Remembered) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("openapi.yaml"), V30).unwrap();
    let root = dir.path().join("shop");
    Collection::create(&root, "Shop", format).unwrap();
    let import = import::read(V30, &Options::default()).unwrap();
    let added = Collection::open(&root)
        .unwrap()
        .add_import(
            Path::new(""),
            &import,
            ImportSettings::Collection,
            &MemoryStore::new(),
        )
        .unwrap();
    let collection = Collection::open(&root).unwrap();
    let home = added.home.unwrap();
    let remembered = remember(&collection, &home, &dir.path().join("openapi.yaml")).unwrap();
    (dir, collection, remembered)
}

#[test]
fn an_import_remembers_its_file() {
    let (dir, collection, remembered) = imported(Format::Butter);
    assert_eq!(
        remembered,
        Remembered::InCollection("../openapi.yaml".into())
    );
    let file = collection.root.join("collection.butter");
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("name = \"Shop\"\nspecification = \"../openapi.yaml\"\n"),
        "{text}"
    );
    let specifications = Specifications::of(&collection);
    for (_, entry) in collection.requests() {
        assert!(specifications.operation_of(entry, None).is_some());
    }
    // Again, it changes nothing.
    remember(&collection, Path::new(""), &dir.path().join("openapi.yaml")).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), text);

    // One kept elsewhere isn't written where others would get it.
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(elsewhere.path().join("api.yaml"), V31).unwrap();
    let remembered = remember(
        &collection,
        Path::new(""),
        &elsewhere.path().join("api.yaml"),
    );
    assert_eq!(remembered.unwrap(), Remembered::OnThisComputer);
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    let (_, used) = &files(&collection)[0];
    assert!(used.ends_with("api.yaml"));
}

#[test]
fn an_import_into_a_folder_is_for_that_folder() {
    let (dir, collection, _) = imported(Format::Butter);
    let mut import = import::read(V31, &Options::default()).unwrap();
    import.name = Some("Second".into());
    fs::write(dir.path().join("second.yaml"), V31).unwrap();
    // Nothing like it is there yet.
    fs::create_dir(collection.root.join("new")).unwrap();
    fs::write(
        collection.root.join("new/folder.butter"),
        "# mine\norder = 3\n",
    )
    .unwrap();
    let collection = Collection::open(&collection.root).unwrap();
    let added = collection
        .add_import(
            Path::new("new"),
            &import,
            ImportSettings::Folder,
            &MemoryStore::new(),
        )
        .unwrap();
    let home = added.home.unwrap();
    assert!(home.starts_with("new") && home != Path::new("new"));
    let collection = Collection::open(&collection.root).unwrap();
    remember(&collection, &home, &dir.path().join("second.yaml")).unwrap();
    let specifications = Specifications::of(&collection);
    let file = |path: &Path| {
        let found = specifications.at(path).unwrap().unwrap();
        found.file().file_name().unwrap().to_owned()
    };
    assert_eq!(file(&home.join("x.butter")), "second.yaml");
    assert_eq!(file(Path::new("orders/x.butter")), "openapi.yaml");
    // A folder's own comments and settings stay.
    remember(
        &collection,
        Path::new("new"),
        &dir.path().join("second.yaml"),
    )
    .unwrap();
    let text = fs::read_to_string(collection.root.join("new/folder.butter")).unwrap();
    assert!(
        text.contains("# mine") && text.contains("order = 3"),
        "{text}"
    );
    assert!(
        text.contains("specification = \"../second.yaml\""),
        "{text}"
    );
}

#[test]
fn other_formats_and_conversions_keep_it() {
    for format in [Format::Bru, Format::OpenCollection] {
        let (_dir, collection, remembered) = imported(format);
        assert_eq!(
            remembered,
            Remembered::InCollection("../openapi.yaml".into())
        );
        let marker = collection.root.join(format.marker());
        let settings = fs::read_to_string(&marker).unwrap();
        // As for someone who cloned it, or after another program rewrote
        // its settings.
        let _ = fs::remove_dir_all(collection.root.join(".butter"));
        assert!(!settings.contains("openapi.yaml"), "{settings}");
        let cloned = Collection::open(&collection.root).unwrap();
        let specifications = Specifications::of(&cloned);
        assert_eq!(specifications.problems().count(), 0);
        for (_, entry) in cloned.requests() {
            assert!(specifications.operation_of(entry, None).is_some());
        }
        // A conflict in the file is told, not taken for no specification.
        let file = collection.root.join("spec-sync.json");
        fs::write(file, "<<<<<<< HEAD\n").unwrap();
        let broken = Specifications::of(&cloned);
        assert!(broken.problems().next().unwrap().contains("resolve it"));
    }

    let (_dir, collection, _) = imported(Format::Butter);
    let into = collection.root.with_file_name("converted");
    let plan = collection.convert(Format::Bru, Some(&into)).unwrap();
    assert!(
        !plan.report.to_text().contains("specification"),
        "{}",
        plan.report.to_text()
    );
    plan.apply(&MemoryStore::new(), &MemoryStore::new())
        .unwrap();
    let converted = Collection::open(&into).unwrap();
    let specifications = Specifications::of(&converted);
    assert!(specifications.at(Path::new("x.bru")).unwrap().is_ok());
}

#[test]
fn a_folder_that_moves_keeps_its_own() {
    let mut local = LocalSettings::default();
    local.set_specification(Path::new("a/b"), Some("/x.yaml"));
    assert!(local.request_moved(Path::new("a"), Some(Path::new("c"))));
    assert_eq!(local.specification(Path::new("c/b")), Some("/x.yaml"));
    assert!(local.request_moved(Path::new("c"), None));
    assert_eq!(local.specification(Path::new("c/b")), None);
}

#[test]
fn what_cannot_be_used_says_why() {
    let (_dir, collection, _) = imported(Format::Butter);
    let file = collection.root.join("collection.butter");
    for (path, why) in [
        ("https://api.shop.test/openapi.json", "wasn't fetched yet"),
        ("gone.yaml", "can't be read"),
        ("collection.butter", "isn't an API description"),
        (".", "isn't an API description"),
    ] {
        fs::write(
            &file,
            format!("format = 1\nname = \"Shop\"\nspecification = \"{path}\"\n"),
        )
        .unwrap();
        let specifications = Specifications::of(&collection);
        let problem = specifications.problems().next().unwrap();
        assert!(problem.contains(why), "{path}: {problem}");
        assert!(specifications.at(Path::new("a.butter")).unwrap().is_err());
    }
}

#[test]
fn untested_operations_and_statuses_are_listed() {
    let (_dir, collection, _) = imported(Format::Butter);
    let find = |name: &str| -> PathBuf {
        let requests = collection.requests();
        let (_, entry) = requests
            .iter()
            .find(|(_, e)| e.request.url.ends_with(name))
            .unwrap();
        collection.root.join(&entry.path)
    };
    let add = |file: &Path, assertion: &str| {
        let text = fs::read_to_string(file).unwrap();
        fs::write(file, format!("assertions = [\n  {assertion},\n]\n{text}")).unwrap();
    };
    let (create, one, recent) = (find("/orders"), find(":id"), find("/recent"));
    add(&create, r#"{ check = "res.status", expect = "eq 201" }"#);
    add(
        &one,
        r#"{ check = "res.status", expect = "eq 200", enabled = false }"#,
    );
    fs::write(
        one.with_extension("test.js"),
        "// status 404 is for later\ntest('one', () => expect(res.status).to.equal(200));\n",
    )
    .unwrap();
    fs::remove_file(&recent).unwrap();
    let collection = Collection::open(&collection.root).unwrap();
    let coverage = Specifications::of(&collection).untested(&collection, Path::new(""));
    assert_eq!(coverage.operations, 3);
    let found: Vec<_> = coverage
        .untested
        .iter()
        .map(|u| (u.operation.as_str(), u.missing.clone()))
        .collect();
    assert_eq!(
        found,
        [
            ("POST /orders", Missing::Statuses(vec!["4XX".into()])),
            ("GET /orders/{id}", Missing::Statuses(vec!["404".into()])),
            ("GET /orders/recent", Missing::Request),
        ]
    );
    // Any 4xx is one.
    let text = fs::read_to_string(&create).unwrap();
    fs::write(&create, text.replace("eq 201", "in [201, 422]")).unwrap();
    let collection = Collection::open(&collection.root).unwrap();
    let coverage = Specifications::of(&collection).untested(&collection, Path::new(""));
    assert_eq!(coverage.untested.len(), 2);
}

// ----- To be read -----

const READ: &str = r#"
openapi: 3.0.3
info: {title: " Shop API ", version: 2.4}
tags: [{name: Orders}, {name: Unused}]
paths:
  /health:
    get: {tags: [Status], responses: {"204": {description: Fine}}}
  /{any}:
    get: {responses: {}}
  /orders:
    parameters: [{name: X-Trace, in: header, schema: {type: string, maxLength: 40}}]
    get:
      tags: [Orders, Other]
      summary: List orders.
      description: Newest first.
      deprecated: true
      parameters:
        - {name: status, in: query, schema: {type: string, enum: [open, shipped, cancelled]}}
        - {name: limit, in: query, description: How many, schema: {type: integer, minimum: 1, maximum: 100, default: 50}}
      responses:
        "200":
          description: |
            A page
            of orders
          headers: {X-Total: {required: true, schema: {type: integer, minimum: 0}}}
          content:
            application/json:
              schema:
                type: object
                required: [orders]
                properties:
                  orders: {type: array, minItems: 1, items: {$ref: '#/components/schemas/Order'}}
                  labels: {type: object, additionalProperties: {type: string}}
        default: {$ref: '#/components/responses/Wrong'}
    post:
      tags: [Orders]
      operationId: createOrder
      requestBody:
        content:
          text/plain: {}
          application/json:
            schema: {$ref: '#/components/schemas/Order'}
            example: {total: 5}
      responses: {"201": {description: Created}}
components:
  responses:
    Wrong: {description: Wrong, content: {application/json: {schema: {oneOf: [{$ref: '#/components/schemas/Late'}, {type: object, title: Busy, properties: {until: {type: string, format: date}}}]}}}}
  schemas:
    Late: {type: object, properties: {by: {type: number, exclusiveMinimum: true, minimum: 0}}}
    Order:
      type: object
      required: [total]
      properties:
        id: {type: integer, readOnly: true}
        note: {type: string, writeOnly: true}
        total: {type: number}
        parent: {$ref: '#/components/schemas/Order'}
"#;

fn outline(specification: &Specification, name: &str) -> Outline {
    specification.outline(&specification.operation(name).unwrap())
}

/// Each field on a line, those inside it below.
fn lines(fields: &[Field], depth: usize, out: &mut Vec<String>) {
    for f in fields {
        let required = match f.required {
            Some(true) => " required",
            Some(false) => "",
            None => " any",
        };
        out.push(format!(
            "{}{}: {}{required} | {}",
            "  ".repeat(depth),
            f.name,
            f.kind,
            f.description
        ));
        lines(&f.fields, depth + 1, out);
    }
}

fn listed(fields: &[Field]) -> Vec<String> {
    let mut out = Vec::new();
    lines(fields, 0, &mut out);
    out
}

#[test]
fn operations_are_grouped_by_tag_in_the_order_listed() {
    let specification = read(READ);
    assert_eq!(specification.title(), Some("Shop API"));
    assert_eq!(specification.version().as_deref(), Some("2.4"));
    let tags: Vec<(String, Vec<String>)> = specification
        .by_tag()
        .into_iter()
        .map(|(tag, list)| (tag, list.iter().map(Operation::title).collect()))
        .collect();
    let owned = |list: &[&str]| list.iter().map(|&s| s.to_owned()).collect::<Vec<_>>();
    assert_eq!(
        tags,
        [
            ("Orders".to_owned(), owned(&["List orders", "createOrder"])),
            ("Status".to_owned(), owned(&["GET /health"])),
            (String::new(), owned(&["GET /{any}"])),
        ]
    );
}

#[test]
fn an_outline_says_what_an_operation_takes_and_answers() {
    let specification = read(READ);
    let list = outline(&specification, "GET /orders");
    assert!(list.deprecated);
    assert_eq!(list.description, "Newest first.");
    assert_eq!(list.body, None);
    let places: Vec<&str> = list.parameters.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(places, ["header", "query", "query"]);
    let parameters: Vec<Field> = list.parameters.into_iter().map(|(_, f)| f).collect();
    assert_eq!(
        listed(&parameters),
        [
            "X-Trace: string | at most 40 characters",
            "status: string | open, shipped or cancelled",
            "limit: integer | How many: 1 to 100, 50 if left out",
        ]
    );

    let [page, wrong] = list.responses.as_slice() else {
        panic!("{:?}", list.responses);
    };
    assert_eq!(
        (page.code.as_str(), page.description.as_str()),
        ("200", "A page of orders")
    );
    assert_eq!(
        listed(&page.headers),
        ["X-Total: integer required | 0 or more"]
    );
    let content = page.content.as_ref().unwrap();
    assert_eq!(content.media, "application/json");
    assert_eq!(content.whole.kind, "object");
    // An order inside an order isn't followed again, and what is only sent
    // isn't in a response.
    assert_eq!(
        listed(&content.whole.fields),
        [
            "orders: array of object required | at least 1 item",
            "  id: integer | ",
            "  total: number required | ",
            "  parent: object | ",
            "labels: object | ",
            "  *: string any | ",
        ]
    );
    assert!(
        content.example.contains("\"orders\": ["),
        "{}",
        content.example
    );

    assert_eq!(wrong.code, "default");
    assert_eq!(
        listed(&wrong.content.as_ref().unwrap().whole.fields),
        [
            "Late: object any | ",
            "  by: number | more than 0",
            "Busy: object any | ",
            "  until: string (date) | ",
        ]
    );

    let create = outline(&specification, "createOrder");
    let body = create.body.unwrap();
    assert_eq!(
        listed(&body.whole.fields),
        [
            "note: string | ",
            "total: number required | ",
            "parent: object | "
        ]
    );
    assert_eq!(body.example, "{\n  \"total\": 5\n}");
    assert_eq!(create.responses[0].content, None);
}

#[test]
fn an_outline_reads_swagger_too() {
    let specification = read(
        r#"
swagger: "2.0"
info: {title: Old, version: "1"}
consumes: [application/json]
produces: [application/json]
paths:
  /login:
    post:
      parameters:
        - {name: body, in: body, schema: {type: object, required: [email], properties: {email: {type: string, format: email}}}}
      responses:
        "200": {description: In, schema: {type: array, items: {type: string}}, examples: {application/json: [a]}}
  /upload:
    post:
      consumes: [multipart/form-data]
      parameters:
        - {name: photo, in: formData, type: file, required: true, description: A picture}
      responses: {"204": {description: Kept}}
"#,
    );
    let login = outline(&specification, "POST /login");
    let body = login.body.unwrap();
    assert_eq!(
        listed(&body.whole.fields),
        ["email: string (email) required | "]
    );
    assert!(body.example.contains("user@example.com"));
    let answer = login.responses[0].content.as_ref().unwrap();
    assert_eq!(answer.whole.kind, "array of string");
    assert_eq!(answer.whole.fields, []);
    assert_eq!(answer.example, "[\n  \"a\"\n]");
    let upload = outline(&specification, "POST /upload");
    let (place, photo) = &upload.parameters[0];
    assert_eq!(
        (place.as_str(), listed(std::slice::from_ref(photo))),
        ("form", vec!["photo: file required | A picture".to_owned()])
    );
}

#[test]
fn schemas_that_lead_to_each_other_stay_readable() {
    // Each of twelve has all of them: followed freely that is 12^8 fields.
    let mut schemas = String::new();
    for a in 0..12 {
        writeln!(schemas, "    S{a}:\n      type: object\n      properties:").unwrap();
        for b in 0..12 {
            writeln!(
                schemas,
                "        p{b}: {{$ref: '#/components/schemas/S{b}'}}"
            )
            .unwrap();
        }
    }
    let text = format!(
        "openapi: 3.0.0\ninfo: {{title: T, version: '1'}}\npaths:\n  /a:\n    get:\n      responses:\n        '200': {{description: OK, content: {{application/json: {{example: {{}}, schema: {{$ref: '#/components/schemas/S0'}}}}}}}}\ncomponents:\n  schemas:\n{schemas}"
    );
    let specification = read(&text);
    let outline = outline(&specification, "GET /a");
    let content = outline.responses[0].content.as_ref().unwrap();
    assert!(listed(&content.whole.fields).len() <= 1000);
}

#[test]
fn covered_lists_the_requests_of_each_operation_and_the_others() {
    let (_dir, collection, _) = imported(Format::Butter);
    fs::write(
        collection.root.join("health.butter"),
        "format = 1\nname = \"Health\"\n\n[request]\nmethod = \"GET\"\nurl = \"{{baseUrl}}/health/deep\"\n",
    )
    .unwrap();
    let collection = Collection::open(&collection.root).unwrap();
    let covered = Specifications::of(&collection).covered(&collection, Path::new(""));
    assert_eq!(covered.operations.len(), 3);
    for operation in &covered.operations {
        assert_eq!(operation.requests.len(), 1);
        assert_eq!(operation.missing, Some(Missing::Tests));
    }
    assert_eq!(covered.others, [PathBuf::from("health.butter")]);
    // A folder without a specification of its own.
    let none = Specifications::of(&collection).covered(&collection, Path::new("orders"));
    assert_eq!(none, Covered::default());
}

#[test]
fn one_operations_request_is_added_again_after_it_was_deleted() {
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let (_dir, collection, _) = imported(format);
        let open = || Collection::open(&collection.root).unwrap();
        let recent = |c: &Collection| {
            let requests = c.requests();
            let found = requests
                .iter()
                .find(|(_, e)| e.request.url.ends_with("/recent"));
            found.map(|(_, e)| e.path.clone())
        };
        let path = recent(&collection).unwrap();
        fs::remove_file(collection.root.join(&path)).unwrap();
        let before = open();
        let (_, file) = files(&before).remove(0);
        let specification = Specification::read(&file).unwrap();
        let changes = Changes::of(&before, Path::new(""), &specification).unwrap();
        let added = changes.add(&before, "GET /orders/recent").unwrap();
        assert_eq!(recent(&open()), Some(added), "{format:?}");
        assert_eq!(open().requests().len(), before.requests().len() + 1);
        assert!(changes.add(&before, "GET /nowhere").is_err());
    }
}

#[test]
fn a_forgotten_specification_leaves_everything_else() {
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let (_dir, collection, _) = imported(format);
        assert_eq!(files(&collection).len(), 1);
        let requests = collection.requests().len();
        forget(&collection, Path::new("")).unwrap();
        forget(&collection, Path::new("")).unwrap();
        let collection = Collection::open(&collection.root).unwrap();
        assert_eq!(files(&collection), [], "{format:?}");
        assert_eq!(collection.requests().len(), requests);
        // What was synced is still known once it is chosen again.
        assert!(collection.root.join(sync::FILE).exists());
    }
    // One that was only on this computer.
    let (dir, collection, _) = imported(Format::Butter);
    forget(&collection, Path::new("")).unwrap();
    let mut local = LocalSettings::load(&collection.root).unwrap();
    let file = dir.path().join("elsewhere.yaml");
    local.set_specification(Path::new(""), Some(&file.to_string_lossy()));
    local.save(&collection.root).unwrap();
    assert_eq!(files(&collection).len(), 1);
    forget(&collection, Path::new("")).unwrap();
    assert_eq!(files(&collection), []);
}
