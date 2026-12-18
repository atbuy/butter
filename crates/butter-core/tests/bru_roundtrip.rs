//! Every fixture must come back byte for byte after parsing and writing.

use std::fs;
use std::path::Path;

use butter_core::bru::Document;

/// Every `.bru` file under `dir`, skipping `node_modules`, which holds a file
/// that is deliberately broken (the loader must never read it).
fn bru_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("fixtures directory exists") {
        let path = entry.expect("readable directory entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "node_modules") {
                bru_files(&path, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "bru") {
            out.push(path);
        }
    }
}

#[test]
fn every_fixture_round_trips_exactly() {
    let mut files = Vec::new();
    bru_files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"),
        &mut files,
    );
    let mut count = 0;
    for path in files {
        let text = fs::read_to_string(&path).expect("fixture is UTF-8");
        let doc = Document::parse(&text)
            .unwrap_or_else(|err| panic!("{} failed to parse: {err}", path.display()));
        assert_eq!(
            doc.to_string(),
            text,
            "{} changed on round trip",
            path.display()
        );
        count += 1;
    }
    assert!(
        count >= 8,
        "expected the fixtures to be found, found {count}"
    );
}

#[test]
fn crlf_fixture_keeps_its_line_endings() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/crlf.bru");
    let text = fs::read_to_string(path).unwrap();
    assert!(
        text.contains("\r\n"),
        "the fixture lost its CRLF endings; check .gitattributes"
    );
}

#[test]
fn empty_and_whitespace_only_inputs_round_trip() {
    for text in ["", "\n", "\r\n", "   ", "\n\n\n", " \t \n"] {
        assert_eq!(Document::parse(text).unwrap().to_string(), text);
    }
}
