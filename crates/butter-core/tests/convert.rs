//! Converting collections between Butter's format and `.bru`.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, ConvertError, Format, Node};
use butter_core::import::Level;
use butter_core::model::{Defaults, Environment, Request};
use butter_core::secrets::{MemoryStore, SecretStore};

/// Copies a fixture collection into `dir`.
fn copy_fixture(name: &str, dir: &Path) -> PathBuf {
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
    let from = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/collections")
        .join(name);
    let root = dir.join(name);
    copy(&from, &root);
    root
}

/// Everything a collection holds, with file paths stripped of their
/// extension, to compare across formats.
#[derive(Debug, PartialEq)]
struct Contents {
    name: String,
    defaults: Defaults,
    folders: Vec<(PathBuf, String, Option<u32>, Defaults)>,
    requests: Vec<(PathBuf, Request)>,
    environments: Vec<Environment>,
}

fn contents(collection: &Collection) -> Contents {
    fn walk(items: &[Node], out: &mut Contents) {
        for item in items {
            match item {
                Node::Folder(f) => {
                    out.folders
                        .push((f.path.clone(), f.name.clone(), f.seq, f.defaults.clone()));
                    walk(&f.items, out);
                }
                Node::Request(r) => out
                    .requests
                    .push((r.path.with_extension(""), r.request.clone())),
            }
        }
    }
    let mut out = Contents {
        name: collection.name.clone(),
        defaults: collection.defaults.clone(),
        folders: Vec::new(),
        requests: Vec::new(),
        environments: collection.environments.clone(),
    };
    walk(&collection.items, &mut out);
    out
}

fn files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            let entry = entry.unwrap();
            let rel = dir.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                walk(root, &rel, out);
            } else {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, Path::new(""), &mut out);
    out.sort();
    out
}

fn notes(report: &butter_core::import::Report) -> Vec<String> {
    report
        .notes()
        .iter()
        .map(|n| format!("{}: {} {:?}", n.level.as_str(), n.message, n.places))
        .collect()
}

fn convert_in_place(root: &Path, to: Format) -> (Contents, Contents) {
    let before = Collection::open(root).unwrap();
    let conversion = before.convert(to, None).unwrap();
    assert!(conversion.in_place());
    let store = MemoryStore::new();
    let done = conversion.apply(&store, &store).unwrap();
    assert_eq!(done.written, conversion.written().count());
    assert_eq!(done.replaced, conversion.replaced().len());
    let after = Collection::open(root).unwrap();
    assert_eq!(after.format, to);
    assert!(after.problems.is_empty(), "{:?}", after.problems);
    (contents(&before), contents(&after))
}

#[test]
fn environment_colors_go_across_every_format() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    let bru = fs::read_to_string(root.join("environments/Staging.bru")).unwrap();
    Collection::open(&root)
        .unwrap()
        .set_environment_color("Staging", Some("#C77A0F"))
        .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("environments/Staging.bru")).unwrap(),
        format!("{bru}color: #C77A0F\n")
    );
    for to in [Format::Butter, Format::OpenCollection, Format::Bru] {
        let (_, after) = convert_in_place(&root, to);
        let color = |name: &str| {
            let env = after.environments.iter().find(|e| e.name == name);
            env.unwrap().color.clone()
        };
        assert_eq!(color("Staging").as_deref(), Some("#C77A0F"), "{to:?}");
        assert_eq!(color("local"), None, "{to:?}");
    }
}

#[test]
fn bru_to_butter_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    let report = Collection::open(&root)
        .unwrap()
        .convert(Format::Butter, None)
        .unwrap()
        .report;
    assert!(report.is_empty(), "{:?}", notes(&report));
    let (before, after) = convert_in_place(&root, Format::Butter);
    assert_eq!(before, after);
    assert_eq!(
        files(&root),
        [
            ".butter/local.json",
            "README.txt",
            "auth/folder.butter",
            "auth/login.butter",
            "collection.butter",
            "environments/Staging.butter",
            "environments/local.butter",
            "health.butter",
            // Ignored by the collection: left alone.
            "node_modules/pkg/ignored.bru",
            "orders/create-order.butter",
            "orders/folder.butter",
            "orders/fulfilment/mark-shipped.butter",
            "orders/list-orders.butter",
        ]
    );
    let config = fs::read_to_string(root.join("collection.butter")).unwrap();
    assert!(
        config.starts_with(
            "format = 1\nname = \"Shop API\"\nignore = [\"node_modules\", \".git\"]\n"
        ),
        "{config}"
    );
}

#[test]
fn butter_to_bru_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop-butter", dir.path());
    let report = Collection::open(&root)
        .unwrap()
        .convert(Format::Bru, None)
        .unwrap()
        .report;
    assert_eq!(
        notes(&report),
        [
            r#"changed: Comments aren't carried over: .bru files have no place for them. ["orders/list-orders.butter", "environments/Staging.butter"]"#
        ]
    );
    let (before, after) = convert_in_place(&root, Format::Bru);
    assert_eq!(before, after);
    assert!(root.join("bruno.json").is_file());
    assert!(!root.join("collection.butter").exists());
    assert!(root.join("node_modules/pkg/ignored.butter").is_file());
}

#[test]
fn there_and_back_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    let start = contents(&Collection::open(&root).unwrap());
    let bru = fs::read_to_string(root.join("orders/create-order.bru")).unwrap();
    convert_in_place(&root, Format::Butter);
    let (_, back) = convert_in_place(&root, Format::Bru);
    assert_eq!(start, back);
    // The same blocks, in the same order: Butter writes `.bru` as it is.
    assert_eq!(
        fs::read_to_string(root.join("orders/create-order.bru")).unwrap(),
        bru
    );
}

#[test]
fn scripts_move_between_blocks_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    let login = root.join("auth/login.bru");
    let mut text = fs::read_to_string(&login).unwrap();
    text.push_str("\nscript:pre-request {\n  bru.setVar(\"a\", 1);\n}\n\ntests {\n  test(\"ok\", () => {});\n}\n");
    fs::write(&login, text).unwrap();
    let mut folder = fs::read_to_string(root.join("orders/folder.bru")).unwrap();
    folder.push_str("\nscript:post-response {\n  console.log(res.status);\n}\n");
    fs::write(root.join("orders/folder.bru"), folder).unwrap();

    let (before, after) = convert_in_place(&root, Format::Butter);
    assert_eq!(before, after);
    assert_eq!(
        fs::read_to_string(root.join("auth/login.pre.js")).unwrap(),
        "bru.setVar(\"a\", 1);"
    );
    assert!(root.join("auth/login.test.js").is_file());
    assert!(root.join("orders/folder.post.js").is_file());

    let (before, after) = convert_in_place(&root, Format::Bru);
    assert_eq!(before, after);
    assert!(!root.join("auth/login.pre.js").exists());
    assert!(!root.join("orders/folder.post.js").exists());
    assert!(
        fs::read_to_string(&login)
            .unwrap()
            .contains("script:pre-request {")
    );
}

#[test]
fn what_doesnt_carry_over_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    fs::write(
        root.join("bruno.json"),
        r#"{ "version": "1", "name": "Shop API", "type": "collection", "scripts": { "filesystemAccess": { "allow": true } }, "presets": {} }"#,
    )
    .unwrap();
    let health = root.join("health.bru");
    let mut text = fs::read_to_string(&health).unwrap();
    text.push_str("\nauth:bearer {\n  token: old\n}\n\nlater {\n  name: Fine\n}\n");
    fs::write(&health, text).unwrap();
    let collection = Collection::open(&root).unwrap();
    let report = collection.convert(Format::Butter, None).unwrap().report;
    assert_eq!(
        notes(&report),
        [
            r#"not imported: Blocks Butter doesn't read aren't carried over: later. ["health.bru"]"#,
            "left out: Settings in bruno.json that Butter doesn't use are left out: presets, scripts. []",
            r#"left out: Settings that aren't used, for another body or auth than the one chosen, are left out: auth:bearer. ["health.bru"]"#,
        ]
    );
    assert!(!report.is_complete());
}

#[test]
fn what_bru_cant_hold_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop-butter", dir.path());
    fs::write(root.join("health.pre.py"), "print('hi')\n").unwrap();
    let health = root.join("health.butter");
    let text = fs::read_to_string(&health).unwrap();
    fs::write(&health, format!("retries = 3\n{text}")).unwrap();
    let collection = Collection::open(&root).unwrap();
    let conversion = collection.convert(Format::Bru, None).unwrap();
    let report = notes(&conversion.report);
    assert!(
        report.contains(&r#"not imported: Keys Butter doesn't read aren't carried over: retries. ["health.butter"]"#.to_owned()),
        "{report:?}"
    );
    assert!(
        report.contains(&r#"kept, not used yet: .bru files can't hold Python scripts: they stay in their files beside it. ["health.butter"]"#.to_owned()),
        "{report:?}"
    );
    conversion
        .apply(&MemoryStore::new(), &MemoryStore::new())
        .unwrap();
    assert!(root.join("health.pre.py").is_file());
}

#[test]
fn tags_carry_over_without_a_note() {
    for to in [Format::Bru, Format::OpenCollection] {
        let dir = tempfile::tempdir().unwrap();
        let root = copy_fixture("shop-butter", dir.path());
        let health = root.join("health.butter");
        let text = fs::read_to_string(&health).unwrap();
        fs::write(&health, format!("tags = [\"smoke\", \"fast\"]\n{text}")).unwrap();
        let collection = Collection::open(&root).unwrap();
        let report = collection.convert(to, None).unwrap().report;
        assert!(report.is_complete(), "{:?}", notes(&report));
        let (before, after) = convert_in_place(&root, to);
        assert_eq!(before, after);
        let tagged = |c: &Contents| c.requests.iter().any(|(_, r)| r.tags == ["smoke", "fast"]);
        assert!(tagged(&after));
    }
}

#[test]
fn into_a_new_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    let before = files(&root);
    let collection = Collection::open(&root).unwrap();
    let from = MemoryStore::new();
    from.set("Staging", "password", "hunter2").unwrap();
    from.set(".proxy", "password", "proxy-pass").unwrap();
    let target = dir.path().join("converted");
    let conversion = collection.convert(Format::Butter, Some(&target)).unwrap();
    assert!(!conversion.in_place());
    assert_eq!(
        notes(&conversion.report),
        [
            "left out: node_modules is ignored by the collection and isn't copied into the new folder. []"
        ]
    );
    let to = MemoryStore::new();
    let done = conversion.apply(&from, &to).unwrap();
    assert_eq!(done.copied, 2);
    assert_eq!(done.secrets, 2);
    assert!(done.unstored.is_empty());
    assert_eq!(
        to.get("Staging", "password").unwrap().as_deref(),
        Some("hunter2")
    );
    assert_eq!(
        to.get(".proxy", "password").unwrap().as_deref(),
        Some("proxy-pass")
    );
    // The old collection is as it was.
    assert_eq!(files(&root), before);
    assert!(files(&target).contains(&".butter/local.json".to_owned()));
    assert!(files(&target).contains(&"README.txt".to_owned()));
    let converted = Collection::open(&target).unwrap();
    assert_eq!(contents(&collection), contents(&converted));
}

#[test]
fn refusals() {
    let dir = tempfile::tempdir().unwrap();
    let root = copy_fixture("shop", dir.path());
    let collection = Collection::open(&root).unwrap();
    assert!(matches!(
        collection.convert(Format::Bru, None),
        Err(ConvertError::SameFormat(Format::Bru))
    ));
    // Into itself, or into a folder that has files.
    assert!(matches!(
        collection.convert(Format::Butter, Some(&root.join("new"))),
        Err(ConvertError::InsideCollection(_))
    ));
    fs::create_dir(dir.path().join("full")).unwrap();
    fs::write(dir.path().join("full/a.txt"), "").unwrap();
    assert!(matches!(
        collection.convert(Format::Butter, Some(&dir.path().join("full"))),
        Err(ConvertError::NotEmpty(_))
    ));
    // A file in the way.
    fs::write(root.join("health.butter"), "").unwrap();
    let err = collection.convert(Format::Butter, None).unwrap_err();
    assert!(matches!(&err, ConvertError::Exists(p) if p.ends_with("health.butter")));
    fs::remove_file(root.join("health.butter")).unwrap();
    // A file that can't be read would be lost.
    fs::write(root.join("broken.bru"), "meta {\n  name: Broken\n").unwrap();
    let collection = Collection::open(&root).unwrap();
    let err = collection.convert(Format::Butter, None).unwrap_err();
    assert!(matches!(&err, ConvertError::Problems(p) if p.len() == 1));
    assert!(
        err.to_string()
            .starts_with("1 file of the collection can't be read")
    );
    assert_eq!(Level::Lost.as_str(), "not imported");
}
