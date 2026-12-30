//! Keeping requests in step with a changed API description.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format, ImportSettings, RequestFile};
use butter_core::import::{self, Options};
use butter_core::model::{Body, Request};
use butter_core::secrets::MemoryStore;
use butter_core::specification::sync::{Change, Changes, Choice, Difference, FILE, Kind};
use butter_core::specification::{Specification, remember};

const OLD: &str = r#"
openapi: 3.0.3
info: {title: Shop, version: "1"}
servers: [{url: "https://shop.test/v1"}]
paths:
  /orders:
    get:
      tags: [orders]
      summary: List orders
      operationId: listOrders
      parameters:
        - {name: limit, in: query, required: true, schema: {type: integer, default: 20}}
        - {name: sort, in: query, required: true, schema: {type: string, default: newest}}
        - {name: X-Trace, in: header, required: true, schema: {type: string, default: a}}
      responses: {"200": {description: Orders}}
    post:
      tags: [orders]
      summary: Create order
      operationId: createOrder
      requestBody: {content: {application/json: {example: {sku: TPS-001, note: "", quantity: 1}}}}
      responses: {"201": {description: Created}}
  /orders/{id}:
    parameters: [{name: id, in: path, required: true, schema: {type: integer}}]
    patch:
      tags: [orders]
      summary: Mark as shipped
      operationId: shipOrder
      responses: {"200": {description: Shipped}}
  /products/{sku}/price:
    parameters: [{name: sku, in: path, required: true, schema: {type: string}}]
    put:
      tags: [products]
      summary: Update price
      responses: {"200": {description: Updated}}
"#;

/// `limit` and `sort` have new values, `X-Trace` is gone, `currency` is new
/// in two places, `note` is gone, an operation moved, one is new and one is
/// gone.
const NEW: &str = r#"
openapi: 3.0.3
info: {title: Shop, version: "2"}
servers: [{url: "https://shop.test/v1"}]
paths:
  /orders:
    get:
      tags: [orders]
      summary: List orders
      operationId: listOrders
      parameters:
        - {name: limit, in: query, required: true, schema: {type: integer, default: 50}}
        - {name: sort, in: query, required: true, schema: {type: string, default: oldest}}
        - {name: currency, in: query, schema: {type: string}}
      responses: {"200": {description: Orders}}
    post:
      tags: [orders]
      summary: Create order
      operationId: createOrder
      requestBody: {content: {application/json: {example: {sku: TPS-001, quantity: 1, currency: EUR}}}}
      responses: {"201": {description: Created}}
  /orders/{id}/shipment:
    parameters: [{name: id, in: path, required: true, schema: {type: integer}}]
    patch:
      tags: [orders]
      summary: Mark as shipped
      operationId: shipOrder
      responses: {"200": {description: Shipped}}
  /orders/{id}/refunds:
    parameters: [{name: id, in: path, required: true, schema: {type: integer}}]
    post:
      tags: [orders]
      summary: Refund an order
      responses: {"201": {description: Refunded}}
"#;

const FORMATS: [Format; 3] = [Format::Butter, Format::Bru, Format::OpenCollection];

struct Shop {
    dir: tempfile::TempDir,
}

impl Shop {
    fn new(format: Format) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let shop = Self { dir };
        fs::write(shop.api(), OLD).unwrap();
        fs::create_dir(shop.root()).unwrap();
        Collection::create(&shop.root(), "Shop", format).unwrap();
        let import = import::read(OLD, &Options::default()).unwrap();
        shop.collection()
            .add_import(
                Path::new(""),
                &import,
                ImportSettings::Collection,
                &MemoryStore::default(),
            )
            .unwrap();
        remember(&shop.collection(), Path::new(""), &shop.api()).unwrap();
        shop
    }

    fn api(&self) -> PathBuf {
        self.dir.path().join("api.yaml")
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("shop")
    }

    fn collection(&self) -> Collection {
        Collection::open(self.root()).unwrap()
    }

    fn describe(&self, text: &str) {
        fs::write(self.api(), text).unwrap();
    }

    fn changes(&self) -> Changes {
        let specification = Specification::read(&self.api()).unwrap();
        Changes::of(&self.collection(), Path::new(""), &specification).unwrap()
    }

    fn sync(&self) -> butter_core::specification::sync::Applied {
        let changes = self.changes();
        let choices: Vec<_> = changes.list.iter().map(Change::default_choice).collect();
        changes.apply(&self.collection(), &choices).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        let collection = self.collection();
        let found = collection.requests();
        let entry = found.iter().find(|(_, e)| e.request.name == name);
        entry.unwrap_or_else(|| panic!("no {name}")).1.path.clone()
    }

    fn request(&self, name: &str) -> Request {
        RequestFile::open(self.root().join(self.path(name)))
            .unwrap()
            .request()
    }

    fn edit(&self, name: &str, edit: impl FnOnce(&mut Request)) {
        let mut file = RequestFile::open(self.root().join(self.path(name))).unwrap();
        let mut request = file.request();
        edit(&mut request);
        file.save_request(&request).unwrap();
    }

    /// Every file and what is in it.
    fn files(&self) -> Vec<(PathBuf, String)> {
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push((path.clone(), fs::read_to_string(&path).unwrap()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root(), &mut out);
        out.sort();
        out
    }
}

fn change<'a>(changes: &'a Changes, operation: &str) -> &'a Change {
    let found = changes.list.iter().find(|c| c.operation == operation);
    found.unwrap_or_else(|| panic!("no {operation} in {:#?}", changes.list))
}

fn differences(change: &Change) -> &[Difference] {
    match &change.kind {
        Kind::Changed { differences, .. } => differences,
        other => panic!("{other:?}"),
    }
}

fn json(request: &Request) -> &str {
    match &request.body {
        Body::Json(text) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn nothing_differs_after_an_import() {
    for format in FORMATS {
        let shop = Shop::new(format);
        assert!(shop.root().join(FILE).is_file(), "{format:?}");
        let changes = shop.changes();
        assert!(!changes.first, "{format:?}");
        assert_eq!(changes.list, [], "{format:?}");
    }
}

#[test]
fn a_changed_description_is_followed() {
    for format in FORMATS {
        let shop = Shop::new(format);
        shop.describe(NEW);
        let changes = shop.changes();
        assert_eq!(changes.list.len(), 5, "{format:?} {:#?}", changes.list);
        assert_eq!(
            change(&changes, "POST /orders/{id}/refunds").kind,
            Kind::New
        );
        let Kind::Changed { moved_from, .. } =
            &change(&changes, "PATCH /orders/{id}/shipment").kind
        else {
            panic!("moved")
        };
        assert_eq!(moved_from.as_deref(), Some("/orders/{id}"));

        let done = shop.sync();
        assert_eq!(done.added.len(), 1, "{format:?}");
        assert_eq!(done.updated.len(), 3, "{format:?}");
        assert_eq!(done.kept.len(), 1, "{format:?}");
        let list = shop.request("List orders");
        assert_eq!(list.url, "{{baseUrl}}/orders?limit=50&sort=oldest");
        assert!(
            !list
                .query
                .iter()
                .find(|p| p.name == "currency")
                .unwrap()
                .enabled
        );
        assert_eq!(list.headers, []);
        assert_eq!(
            shop.request("Mark as shipped").url,
            "{{baseUrl}}/orders/:id/shipment"
        );
        let create = shop.request("Create order");
        assert!(json(&create).contains("EUR") && !json(&create).contains("note"));
        // In the folder of its tag, beside the others.
        assert_eq!(
            shop.path("Refund an order").parent(),
            shop.path("List orders").parent()
        );
        shop.request("Update price");
        assert_eq!(shop.changes().list, [], "{format:?}: asked again");
    }
}

#[test]
fn edits_stay_and_arent_asked_about_twice() {
    for format in FORMATS {
        let shop = Shop::new(format);
        shop.edit("List orders", |r| {
            r.query[0].value = "3".into();
            r.url = "{{baseUrl}}/orders?limit=3&sort=newest".into();
        });
        shop.edit("Create order", |r| {
            r.body = Body::Json(
                "{\n  \"sku\": {{sku}},\n  \"note\": \"Leave it\",\n  \"mine\": 1\n}".into(),
            );
        });
        assert_eq!(shop.changes().list, [], "{format:?}: edits alone");
        shop.describe(NEW);
        let changes = shop.changes();
        let list = differences(change(&changes, "GET /orders"));
        let limit = list.iter().find(|d| d.name == "limit").unwrap();
        assert!(limit.edited && !limit.take);
        assert_eq!(limit.yours.as_ref().unwrap().value, "3");
        assert_eq!(limit.spec.as_ref().unwrap().value, "50");
        assert_eq!(limit.was.as_ref().unwrap().value, "20");
        assert!(list.iter().find(|d| d.name == "sort").unwrap().take);
        shop.sync();
        assert_eq!(
            shop.request("List orders").url,
            "{{baseUrl}}/orders?limit=3&sort=oldest"
        );
        assert_eq!(
            json(&shop.request("Create order")),
            "{\n  \"sku\": {{sku}},\n  \"note\": \"Leave it\",\n  \"mine\": 1,\n  \"currency\": \"EUR\"\n}",
            "{format:?}"
        );
        assert_eq!(shop.changes().list, [], "{format:?}: asked again");
        shop.describe(&NEW.replace("default: 50", "default: 99"));
        let again = shop.changes();
        let limit = &differences(change(&again, "GET /orders"))[0];
        assert_eq!(limit.was.as_ref().unwrap().value, "50");
        assert!(limit.edited);
    }
}

#[test]
fn tests_scripts_and_examples_are_never_touched() {
    let shop = Shop::new(Format::Butter);
    let path = shop.root().join(shop.path("List orders"));
    fs::write(path.with_extension("test.js"), "test('a', () => {});\n").unwrap();
    let examples = path.with_extension("examples.toml");
    let before = fs::read(&examples).ok();
    shop.describe(NEW);
    shop.sync();
    assert_eq!(
        fs::read_to_string(path.with_extension("test.js")).unwrap(),
        "test('a', () => {});\n"
    );
    assert_eq!(fs::read(&examples).ok(), before);
}

#[test]
fn choices_are_followed() {
    let shop = Shop::new(Format::Butter);
    let price = shop.root().join(shop.path("Update price"));
    fs::write(price.with_extension("test.js"), "// mine\n").unwrap();
    shop.describe(NEW);
    let changes = shop.changes();
    let choices: Vec<_> = changes
        .list
        .iter()
        .map(|c| match &c.kind {
            Kind::New => Choice::Leave,
            Kind::Removed { .. } => Choice::Do,
            Kind::Changed { differences, .. } => Choice::Take(vec![false; differences.len()]),
        })
        .collect();
    let done = changes.apply(&shop.collection(), &choices).unwrap();
    assert_eq!((done.left, done.kept.len(), done.deleted.len()), (1, 3, 1));
    assert!(!price.exists() && !price.with_extension("test.js").exists());
    assert!(shop.request("List orders").url.contains("limit=20"));
    // What was left is still there, the rest is settled.
    let left = shop.changes().list;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].kind, Kind::New);
}

#[test]
fn a_deleted_request_isnt_offered_again() {
    let shop = Shop::new(Format::Butter);
    let path = shop.path("Create order");
    shop.collection().delete(&path).unwrap();
    assert_eq!(shop.changes().list, []);
    shop.describe(NEW);
    let changes = shop.changes();
    assert!(changes.list.iter().all(|c| c.operation != "POST /orders"));
}

#[test]
fn without_a_sync_file_yours_stays() {
    let shop = Shop::new(Format::OpenCollection);
    fs::remove_file(shop.root().join(FILE)).unwrap();
    shop.describe(NEW);
    let changes = shop.changes();
    assert!(changes.first);
    let list = differences(change(&changes, "GET /orders"));
    assert!(list.iter().all(|d| !d.take && !d.edited && d.was.is_none()));
    // Found by its name, as nothing else tells.
    let moved = change(&changes, "PATCH /orders/{id}/shipment");
    assert_eq!(differences(moved)[0].name, "");
    let before = shop.request("List orders");
    shop.sync();
    assert_eq!(shop.request("List orders"), before);
    let after = shop.changes();
    assert!(!after.first);
    assert_eq!(after.list, []);
}

#[test]
fn sending_an_optional_parameter_isnt_a_difference() {
    let shop = Shop::new(Format::Butter);
    shop.describe(NEW);
    shop.sync();
    shop.edit("List orders", |r| {
        let currency = r.query.iter_mut().find(|p| p.name == "currency").unwrap();
        currency.enabled = true;
        r.url = "{{baseUrl}}/orders?limit=50&sort=oldest&currency=".into();
    });
    fs::remove_file(shop.root().join(FILE)).unwrap();
    assert_eq!(shop.changes().list, []);
}

#[cfg(unix)]
#[test]
fn a_failure_puts_everything_back() {
    use std::os::unix::fs::PermissionsExt as _;
    let shop = Shop::new(Format::Butter);
    shop.describe(NEW);
    let before = shop.files();
    let changes = shop.changes();
    let choices: Vec<_> = changes
        .list
        .iter()
        .map(|c| match c.kind {
            Kind::Removed { .. } => Choice::Do,
            _ => c.default_choice(),
        })
        .collect();
    // The last thing done, deleting in this folder, fails.
    let folder = shop.root().join(shop.path("Update price"));
    let folder = folder.parent().unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(folder.join("probe"), "").is_ok() {
        return; // Run by root, for whom nothing fails.
    }
    let result = changes.apply(&shop.collection(), &choices);
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
    let after = shop.files();
    let names = |files: &[(PathBuf, String)]| files.iter().map(|f| f.0.clone()).collect::<Vec<_>>();
    assert_eq!(names(&after), names(&before));
    for (after, before) in after.iter().zip(&before) {
        assert_eq!(after, before);
    }
}

/// Every file of the collection, with what is in it.
fn files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.insert(path.clone(), Vec::new());
                dirs.push(path);
            } else {
                let text = fs::read(&path).unwrap();
                found.insert(path, text);
            }
        }
    }
    found
}

/// Does everything there is: follows, adds in a new folder, and deletes.
fn sync_all(shop: &Shop) -> butter_core::specification::sync::Undo {
    shop.describe(&NEW.replace(
        "tags: [orders]\n      summary: Refund",
        "tags: [refunds]\n      summary: Refund",
    ));
    let changes = shop.changes();
    let choices = vec![Choice::Do; changes.list.len()];
    let (applied, undo) = changes
        .apply_undoable(&shop.collection(), &choices)
        .unwrap();
    assert_eq!(
        (
            applied.added.len(),
            applied.updated.len(),
            applied.deleted.len()
        ),
        (1, 3, 1)
    );
    undo
}

#[test]
fn a_request_with_a_real_id_is_followed_too() {
    for format in FORMATS {
        let shop = Shop::new(format);
        // Typed by hand, in place of the parameter.
        for (name, from, to) in [
            ("Mark as shipped", "/orders/:id", "/orders/1042"),
            ("Update price", "/products/:sku", "/products/TPS-001"),
        ] {
            let collection = shop.collection();
            let requests = collection.requests();
            let found = requests.iter().find(|(_, e)| e.request.name == name);
            let path = shop.root().join(&found.unwrap().1.path);
            let mut file = butter_core::collection::RequestFile::open(&path).unwrap();
            let mut request = file.request();
            request.url = request.url.replace(from, to);
            request.path_params.clear();
            file.save_request(&request).unwrap();
        }
        assert!(shop.changes().list.is_empty(), "{format:?}");

        shop.describe(NEW);
        let changes = shop.changes();
        let moved = change(&changes, "PATCH /orders/{id}/shipment");
        let Kind::Changed {
            moved_from,
            differences,
            ..
        } = &moved.kind
        else {
            panic!("{moved:?}");
        };
        assert_eq!(moved_from.as_deref(), Some("/orders/{id}"));
        // The address is the user's, so it stays unless they say otherwise.
        assert!(differences[0].edited && !differences[0].take);
        let gone = change(&changes, "PUT /products/{sku}/price");
        assert!(matches!(gone.kind, Kind::Removed { .. }), "{gone:?}");
        assert_eq!(changes.list.len(), 5, "{:?}", changes.list);
    }
}

#[test]
fn an_undone_sync_leaves_no_trace() {
    for format in FORMATS {
        let shop = Shop::new(format);
        let before = files(&shop.root());
        let undo = sync_all(&shop);
        assert!(!undo.is_empty());
        assert_ne!(files(&shop.root()), before, "{format:?}");
        undo.undo().unwrap();
        assert_eq!(files(&shop.root()), before, "{format:?}");
        // The same is offered again.
        assert_eq!(shop.changes().list.len(), 5, "{format:?}");
    }
}

#[test]
fn undoing_never_overwrites_later_edits() {
    let shop = Shop::new(Format::Butter);
    let undo = sync_all(&shop);
    let added = shop.collection().requests().iter().find_map(|(_, entry)| {
        (entry.request.name == "Refund an order").then(|| entry.path.clone())
    });
    let added = shop.root().join(added.unwrap());
    let text = fs::read_to_string(&added).unwrap();
    fs::write(&added, format!("{text}\n# mine\n")).unwrap();
    let after = files(&shop.root());
    let why = undo.undo().unwrap_err();
    assert!(why.ends_with("was changed since"), "{why}");
    assert!(!why.contains(shop.root().to_str().unwrap()), "{why}");
    assert_eq!(files(&shop.root()), after);

    // What was put beside it stays when the rest is undone.
    fs::write(&added, text).unwrap();
    let mine = added.with_file_name("notes.txt");
    fs::write(&mine, "mine").unwrap();
    undo.undo().unwrap();
    assert!(mine.is_file() && !added.exists());
}

#[test]
fn a_sync_file_that_cant_be_read_is_an_error() {
    let shop = Shop::new(Format::Butter);
    let specification = Specification::read(&shop.api()).unwrap();
    for (text, says) in [
        ("<<<<<<< HEAD\n", "resolve it first"),
        (r#"{"format": 9, "operations": {}}"#, "newer version"),
    ] {
        fs::write(shop.root().join(FILE), text).unwrap();
        let why = Changes::of(&shop.collection(), Path::new(""), &specification).unwrap_err();
        assert!(why.contains(says), "{why}");
    }
}
