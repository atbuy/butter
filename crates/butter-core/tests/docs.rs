//! The `.butter` files shown in the documentation are ones Butter reads,
//! with no field it would pass over.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::butter::write;
use butter_core::collection::{Collection, Node, RequestFile};
use butter_core::specification::{Link, Specifications, link};
use toml_edit::{DocumentMut, Item, Table, Value};

fn docs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

/// The TOML blocks of a page, each with the `##` heading it is under.
fn blocks(page: &str) -> Vec<(String, String)> {
    let text = fs::read_to_string(docs().join(page)).unwrap();
    let mut heading = String::new();
    let mut block: Option<String> = None;
    let mut found = Vec::new();
    for line in text.lines() {
        if let Some(text) = &mut block {
            if line == "```" {
                found.push((heading.clone(), block.take().unwrap()));
            } else {
                text.push_str(line);
                text.push('\n');
            }
        } else if line == "```toml" {
            block = Some(String::new());
        } else if let Some(title) = line.strip_prefix("## ") {
            title.clone_into(&mut heading);
        }
    }
    assert!(block.is_none(), "{page} has a block that doesn't end");
    found
}

/// Every value in a file, by its path: `body.content`, `headers[0].name`.
fn values(text: &str) -> Vec<(String, String)> {
    fn value(path: String, item: &Value, out: &mut Vec<(String, String)>) {
        match item {
            Value::Array(list) => {
                for (i, item) in list.iter().enumerate() {
                    value(format!("{path}[{i}]"), item, out);
                }
            }
            Value::InlineTable(table) => {
                for (key, item) in table {
                    value(format!("{path}.{key}"), item, out);
                }
            }
            Value::String(text) => out.push((path, text.value().trim_end().to_owned())),
            other => out.push((path, other.clone().decorated("", "").to_string())),
        }
    }
    fn table(path: &str, from: &Table, out: &mut Vec<(String, String)>) {
        for (key, item) in from {
            let path = format!("{path}.{key}");
            match item {
                Item::Value(item) => value(path, item, out),
                Item::Table(from) => table(&path, from, out),
                Item::ArrayOfTables(list) => {
                    for (i, from) in list.iter().enumerate() {
                        table(&format!("{path}[{i}]"), from, out);
                    }
                }
                Item::None => {}
            }
        }
    }
    let document: DocumentMut = text.parse().unwrap_or_else(|e| panic!("{e}\n{text}"));
    let mut out = Vec::new();
    table("", document.as_table(), &mut out);
    out
}

/// Checks that what Butter read, written out again, has everything the
/// example has: a misspelled field would be missing.
fn assert_all_read(page: &str, example: &str, read: &str) {
    let read = values(read);
    for entry in values(example) {
        assert!(
            read.contains(&entry),
            "{page}: {entry:?} isn't read, in\n{example}"
        );
    }
}

/// What Butter reads of the lines an import writes beside the name.
fn specification_lines(root: &Path, example: &str) -> String {
    const SPECIFICATION: &str = "openapi: 3.0.3\npaths: {}\n";
    if !example.contains("specification = ") {
        return String::new();
    }
    let put = |path: &str, text: &str| fs::write(root.join(path), text).unwrap();
    put("../openapi.yaml", SPECIFICATION);
    put("spec-copy.Local.yaml", SPECIFICATION);
    put("environments/Local.butter", "");
    let collection = Collection::open(root).unwrap();
    assert_eq!(Specifications::of(&collection).problems().count(), 0);
    match link(&collection, Path::new("")).unwrap() {
        Link::File(_) => "specification = \"../openapi.yaml\"\n".to_owned(),
        Link::Address(address) => format!(
            "specification = {:?}\nspecification_environment = {:?}\n",
            address.text,
            address.follows.unwrap()
        ),
    }
}

#[test]
fn every_example_file_is_read_whole() {
    let mut checked = 0;
    for page in [
        "first-request.md",
        "scripts.md",
        "request-files.md",
        "collection-files.md",
        "variables.md",
        "assertions.md",
        "specification.md",
    ] {
        for (heading, example) in blocks(page) {
            let dir = tempfile::tempdir().unwrap();
            let root = &dir.path().join("shop");
            for folder in ["environments", "orders"] {
                fs::create_dir_all(root.join(folder)).unwrap();
            }
            let put = |path: &str, text: &str| fs::write(root.join(path), text).unwrap();
            put("collection.butter", "format = 1\nname = \"Docs\"\n");
            put(
                "orders/a.butter",
                "method = \"GET\"\nurl = \"http://localhost\"\n",
            );
            let path = match (page, heading.as_str()) {
                (_, "Examples") => "orders/a.examples.toml",
                ("collection-files.md", "The collection")
                | ("specification.md", "Which file it is" | "From an address") => {
                    "collection.butter"
                }
                ("collection-files.md", "Folders") => "orders/folder.butter",
                ("collection-files.md", "Environments") => "environments/staging.butter",
                _ => "orders/a.butter",
            };
            // An example of one field leaves out what every request needs.
            if path == "orders/a.butter" && !example.contains("method = ") {
                put(path, &format!("method = \"GET\"\n{example}"));
            } else {
                put(path, &example);
            }

            let collection = Collection::open(root).unwrap();
            assert!(
                collection.problems.is_empty(),
                "{page}: {:?} in\n{example}",
                collection.problems
            );
            let Some(Node::Folder(folder)) = collection.items.first() else {
                panic!("{page}: the folder is missing");
            };
            let read = match path {
                "collection.butter" => {
                    let mut text = write::collection(&collection.name, &collection.defaults);
                    // Butter writes no list of its own, but reads this one.
                    if example.contains("ignore = ") {
                        fs::create_dir_all(root.join("tools/fixtures")).unwrap();
                        put("tools/fixtures/b.butter", "not TOML");
                        assert_eq!(Collection::open(root).unwrap().problems, []);
                        text = format!("ignore = {}\n{text}", {
                            let document: DocumentMut = example.parse().unwrap();
                            document["ignore"].to_string()
                        });
                    }
                    text.push_str(&specification_lines(root, &example));
                    text
                }
                "orders/folder.butter" => write::folder(&folder.name, folder.seq, &folder.defaults),
                "environments/staging.butter" => write::environment(&collection.environments[0]),
                "orders/a.examples.toml" => RequestFile::open(root.join("orders/a.butter"))
                    .unwrap()
                    .examples()
                    .unwrap()
                    .iter()
                    .map(write::example)
                    .collect(),
                _ => write::request(&collection.requests()[0].1.request),
            };
            assert_all_read(page, &example, &read);
            checked += 1;
        }
    }
    assert!(checked > 25, "only {checked} examples found");
}
