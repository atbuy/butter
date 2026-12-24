//! What parameters are for: read, written and kept in the three formats.

use std::fs;
use std::path::Path;

use butter_core::bru::Document;
use butter_core::collection::{Collection, Format, RequestFile};
use butter_core::model::{About, KeyValue, Request};
use butter_core::url_params::query_from_url;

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
        let store = butter_core::secrets::MemoryStore::new();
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
