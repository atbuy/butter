//! Writing a request's assertions and tests, and nothing else.

use std::fs;
use std::path::Path;

use butter_core::collection::RequestFile;
use butter_core::model::KeyValue;
use butter_core::script::{Script, check_syntax};

const TESTS: &str =
    "test(\"has an id\", () => {\n  expect(res.body.id).to.be.a(\"number\");\n});\n";

fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

/// Saves the checks and returns the request's file and what else changed.
fn save(name: &str, others: &[(&str, &[u8])]) -> (String, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    for (file, text) in others {
        fs::write(dir.path().join(file), text).unwrap();
    }
    let before = files(dir.path());
    let path = dir.path().join(name);
    let mut file = RequestFile::open(&path).unwrap();
    file.save_checks(&[KeyValue::new("res.status", "eq 201")], Some(TESTS))
        .unwrap();
    let request = RequestFile::open(&path).unwrap().request();
    assert_eq!(request.tests.unwrap().trim(), TESTS.trim());
    assert_eq!(request.assertions, [KeyValue::new("res.status", "eq 201")]);
    let changed = files(dir.path())
        .into_iter()
        .filter(|file| !before.contains(file))
        .map(|(name, _)| name)
        .collect();
    (fs::read_to_string(path).unwrap(), changed)
}

#[test]
fn only_the_tests_change_beside_a_butter_file() {
    // One script isn't text Butter can read, which must not lose it.
    let (text, changed) = save(
        "send.butter",
        &[
            ("send.butter", b"# mine\nname = \"Send\"\nurl = \"/x\"\n"),
            ("send.pre.js", b"vars.set('a', 1)"),
            ("send.post.js", b"\xff\xfe not utf-8"),
            ("send.test.py", b"def test(): pass"),
        ],
    );
    assert_eq!(changed, ["send.butter", "send.test.js"]);
    assert!(
        text.starts_with("# mine\nname = \"Send\"\nurl = \"/x\"\n"),
        "{text}"
    );
}

#[test]
fn the_other_scripts_stay_in_a_bru_file() {
    let before = "meta {\n  name: Send\n}\n\npost {\n  url: /x\n}\n\nscript:pre-request {\n  vars.set('a', 1)\n}\n\ntests {\n  old()\n}\n\ndocs {\n  Kept.\n}\n";
    let (text, changed) = save("send.bru", &[("send.bru", before.as_bytes())]);
    assert_eq!(changed, ["send.bru"]);
    assert!(
        text.contains("script:pre-request {\n  vars.set('a', 1)\n}"),
        "{text}"
    );
    assert!(text.contains("docs {\n  Kept.\n}"), "{text}");
    assert!(!text.contains("old()"), "{text}");
}

#[test]
fn the_other_scripts_stay_in_a_yaml_file() {
    let before = "info:\n  name: Send\n  type: http\nhttp:\n  method: GET\n  url: /x\nruntime:\n  scripts:\n    - type: before-request\n      code: vars.set('a', 1)\n";
    let (text, changed) = save("send.yml", &[("send.yml", before.as_bytes())]);
    assert_eq!(changed, ["send.yml"]);
    assert!(text.contains("code: vars.set('a', 1)"), "{text}");
}

#[test]
fn tests_that_cannot_be_replaced_are_left() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("send.butter");
    fs::write(&path, "name = \"Send\"\n").unwrap();
    fs::write(dir.path().join("send.test.js"), b"\xff").unwrap();
    let before = files(dir.path());
    let mut file = RequestFile::open(&path).unwrap();
    assert!(file.save_checks(&[], Some(TESTS)).is_err());
    assert_eq!(files(dir.path()), before);
}

#[test]
fn a_script_is_checked_without_running() {
    let script = |source: &str| Script {
        source: source.to_owned(),
        file: "send.test.js".into(),
        line: 1,
    };
    check_syntax(&script(TESTS)).unwrap();
    check_syntax(&script("throw new Error('ran')")).unwrap();
    check_syntax(&script("await 1; while (true) {}")).unwrap();
    let error = check_syntax(&script("test('x', () => {\n  expect(1.to\n})")).unwrap_err();
    assert!(error.location.is_some(), "{error:?}");
}
