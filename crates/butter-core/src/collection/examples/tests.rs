use std::fs;

use super::*;
use crate::collection::{Collection, Format};
use crate::model::{About, Body, FormPart, Method, PartValue};

const BRU: &str = "\
meta {
  name: Create order
  type: http
}

post {
  url: {{host}}/orders
  body: json
}

example {
  name: Created
  description: A new order
  
  request: {
    url: {{host}}/orders
    method: post
    mode: json
    body:json: {
      {
        \"sku\": \"A-1\"
      }
    }
  }

  response: {
    headers: {
      content-type: application/json
      ~x-old: 1
    }

    status: {
      code: 201
      text: Created
    }

    body: {
      type: json
      content: '''
        {
          \"id\": 7
        }
      '''
    }
  }
}

example {
  name: Upload
  request: {
    url: {{host}}/orders
    method: POST
    mode: multipartForm
    body:multipart-form: {
      order: '''
        {
        \"sku\": \"A-1\"
        }
      ''' @contentType(application/json)
      note: hello @contentType(text/plain)
    }
  }
  response: {
    status: {
      code: 200
    }
  }
}

example {
  name: Bare
  description: '''
    Two
    lines
  '''
}
";

const YAML: &str = "\
info:
  name: Create order
  type: http
http:
  method: POST
  url: \"{{host}}/orders\"
examples:
  # The good one
  - name: Created
    description: A new order
    request:
      url: \"{{host}}/orders\"
      method: POST
      body:
        type: json
        data: '{\"sku\": \"A-1\"}'
    response:
      status: 201
      statusText: Created
      headers:
        - name: content-type
          value: application/json
      body:
        type: json
        data: |-
          {
            \"id\": 7
          }
  - name: Bare
settings:
  timeout: 100
";

const TOML: &str = "\
# Kept by hand.
[[example]]
name = \"Created\"
description = \"A new order\"

[example.request]
method = \"POST\"
url = \"{{host}}/orders\"

[example.request.body]
type = \"json\"
content = '{\"sku\": \"A-1\"}'

# What the shop answers.
[example.response]
status = 201
headers = [
  { name = \"content-type\", value = \"application/json\" },
]

[example.response.body]
type = \"json\"
content = '''
{
  \"id\": 7
}'''

[[example]]
name = \"Bare\"
";

fn pair(name: &str, value: &str) -> KeyValue {
    KeyValue::new(name, value)
}

fn full(name: &str) -> Example {
    Example {
        name: name.to_owned(),
        description: Some("First line\nsecond line".to_owned()),
        request: ExampleRequest {
            method: Some(Method::Put),
            url: "{{host}}/orders/:id?full=1".to_owned(),
            query: vec![pair("full", "1")],
            path_params: vec![pair("id", "7")],
            headers: vec![
                pair("Accept", "application/json"),
                KeyValue {
                    enabled: false,
                    ..pair("X-Old", "1")
                },
            ],
            body: Body::Json("{\n  \"note\": \"it's\"\n}".to_owned()),
        },
        response: ExampleResponse {
            status: Some(404),
            reason: "Not Found".to_owned(),
            headers: vec![pair("Set-Cookie", "a=1"), pair("Set-Cookie", "b=2")],
            content: ContentKind::Json,
            body: "{\n\n  \"error\": \"no \\\"order\\\" 7\"\n}".to_owned(),
        },
    }
}

/// A request file of each format on disk, with no examples yet.
fn files(dir: &Path) -> [RequestFile; 3] {
    [
        ("a.bru", "meta {\n  name: A\n}\n\nget {\n  url: x\n}\n"),
        (
            "a.yml",
            "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: x\n",
        ),
        ("a.butter", "name = \"A\"\nmethod = \"GET\"\nurl = \"x\"\n"),
    ]
    .map(|(name, text)| {
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        RequestFile::open(path).unwrap()
    })
}

fn names(file: &RequestFile) -> Vec<String> {
    let examples = file.examples().unwrap();
    examples.into_iter().map(|e| e.name).collect()
}

fn unsaved(name: &str, text: &str) -> RequestFile {
    RequestFile::unsaved(PathBuf::from(name), text).unwrap()
}

/// The lines that are only in one of the two texts.
fn changed(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let only = |a: &str, b: &str| {
        let mut rest: Vec<&str> = b.lines().collect();
        a.lines()
            .filter(|line| match rest.iter().position(|l| l == line) {
                Some(at) => {
                    rest.remove(at);
                    false
                }
                None => true,
            })
            .map(|l| l.trim().to_owned())
            .collect()
    };
    (only(before, after), only(after, before))
}

#[test]
fn reads_bru_examples() {
    let examples = unsaved("a.bru", BRU).examples().unwrap();
    assert_eq!(examples.len(), 3);
    let first = &examples[0];
    assert_eq!(first.name, "Created");
    assert_eq!(first.description.as_deref(), Some("A new order"));
    assert_eq!(first.request.method, Some(Method::Post));
    assert_eq!(first.request.url, "{{host}}/orders");
    assert_eq!(
        first.request.body,
        Body::Json("{\n  \"sku\": \"A-1\"\n}".to_owned())
    );
    assert_eq!(first.response.status, Some(201));
    assert_eq!(first.response.reason, "Created");
    assert_eq!(first.response.headers.len(), 2);
    assert!(!first.response.headers[1].enabled);
    assert_eq!(first.response.content, ContentKind::Json);
    assert_eq!(first.response.body, "{\n  \"id\": 7\n}");

    let upload = &examples[1];
    let Body::Multipart(parts) = &upload.request.body else {
        panic!("{:?}", upload.request.body);
    };
    assert_eq!(
        parts[0],
        FormPart {
            name: "order".to_owned(),
            value: PartValue::Text("{\n\"sku\": \"A-1\"\n}".to_owned()),
            content_type: Some("application/json".to_owned()),
            enabled: true,
            about: About::default(),
        }
    );
    assert_eq!(parts.len(), 2);
    // The usual words are filled in when the file has none.
    assert_eq!(upload.response.reason, "OK");

    assert_eq!(examples[2].description.as_deref(), Some("Two\nlines"));
    assert_eq!(examples[2].response, ExampleResponse::default());
}

#[test]
fn a_bru_edit_changes_only_its_lines() {
    let mut file = unsaved("a.bru", BRU);
    assert_eq!(file.text().unwrap(), BRU);
    let mut example = file.examples().unwrap().remove(0);
    example.response.status = Some(202);
    example.response.reason = "Accepted".to_owned();
    file.set_example(0, &example).unwrap();
    let (gone, new) = changed(BRU, &file.text().unwrap());
    assert_eq!(gone, ["code: 201", "text: Created"]);
    assert_eq!(new, ["code: 202", "text: Accepted"]);
    assert_eq!(file.examples().unwrap()[0], example);

    example.name = "Queued".to_owned();
    example.description = None;
    file.set_example(0, &example).unwrap();
    let (gone, new) = changed(BRU, &file.text().unwrap());
    assert!(gone.contains(&"description: A new order".to_owned()));
    assert!(new.contains(&"name: Queued".to_owned()));
    assert_eq!(file.examples().unwrap()[0], example);
    assert_eq!(names(&file), ["Queued", "Upload", "Bare"]);
}

#[test]
fn windows_line_endings_stay() {
    let text = BRU.replace('\n', "\r\n");
    let mut file = unsaved("a.bru", &text);
    let mut example = file.examples().unwrap().remove(0);
    assert_eq!(example.response.body, "{\n  \"id\": 7\n}");
    example.response.body = "{\n}".to_owned();
    file.set_example(0, &example).unwrap();
    let after = file.text().unwrap();
    assert_eq!(after.matches('\n').count(), after.matches("\r\n").count());
    assert_eq!(file.examples().unwrap()[0], example);
}

#[test]
fn a_new_bru_example_is_laid_out_like_the_others() {
    let mut file = unsaved("a.bru", "meta {\n  name: A\n}\n\nget {\n  url: x\n}\n");
    let mut example = full("Missing");
    example.description = Some("No such order".to_owned());
    file.insert_example(0, &example).unwrap();
    let text = file.text().unwrap();
    assert_eq!(
        text,
        "\
meta {
  name: A
}

get {
  url: x
}

example {
  name: Missing
  description: No such order

  request: {
    url: {{host}}/orders/:id?full=1
    method: put
    mode: json

    params:query: {
      full: 1
    }

    params:path: {
      id: 7
    }

    headers: {
      Accept: application/json
      ~X-Old: 1
    }

    body:json: {
      {
        \"note\": \"it's\"
      }
    }
  }

  response: {
    headers: {
      Set-Cookie: a=1
      Set-Cookie: b=2
    }

    status: {
      code: 404
      text: Not Found
    }

    body: {
      type: json
      content: '''
        {

          \"error\": \"no \\\"order\\\" 7\"
        }
      '''
    }
  }
}
"
    );
    assert_eq!(unsaved("a.bru", &text).examples().unwrap(), [example]);
}

#[test]
fn what_a_bru_file_cant_hold_is_refused() {
    let mut file = unsaved("a.bru", BRU);
    let mut example = full("Quotes");
    example.response.body = "a\n'''\nb".to_owned();
    let err = file.insert_example(0, &example).unwrap_err();
    assert!(err.to_string().contains("'''"), "{err}");
    let mut example = full("Two\nlines");
    assert!(file.set_example(0, &example).is_err());
    example.name = "One".to_owned();
    assert!(file.set_example(9, &example).is_err());
    assert_eq!(file.text().unwrap(), BRU);
}

#[test]
fn a_broken_bru_example_says_where() {
    let text = BRU.replacen(
        "      '''\n    }\n  }\n}\n\nexample {\n  name: Upload",
        "    }\n  }\n}\n\nexample {\n  name: Upload",
        1,
    );
    let err = unsaved("a.bru", &text).examples().unwrap_err();
    let FileError::Parse { line, .. } = err else {
        panic!("{err}");
    };
    assert_eq!(line, 11);
}

#[test]
fn reads_and_edits_open_collection_examples() {
    let mut file = unsaved("a.yml", YAML);
    let mut example = file.examples().unwrap().remove(0);
    assert_eq!(example.request.method, Some(Method::Post));
    assert_eq!(
        example.request.body,
        Body::Json("{\"sku\": \"A-1\"}".into())
    );
    assert_eq!(example.response.status, Some(201));
    assert_eq!(example.response.body, "{\n  \"id\": 7\n}");
    assert_eq!(names(&file), ["Created", "Bare"]);

    example.response.status = Some(202);
    example.response.reason = "Accepted".to_owned();
    file.set_example(0, &example).unwrap();
    let (gone, new) = changed(YAML, &file.text().unwrap());
    assert_eq!(gone, ["status: 201", "statusText: Created"]);
    assert_eq!(new, ["status: 202", "statusText: Accepted"]);
    assert_eq!(file.examples().unwrap()[0], example);
}

#[test]
fn reads_and_edits_butter_examples() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.butter");
    fs::write(&path, "method = \"GET\"\nurl = \"x\"\n").unwrap();
    let beside = dir.path().join("a.examples.toml");
    fs::write(&beside, TOML).unwrap();
    let mut file = RequestFile::open(path.clone()).unwrap();
    let mut example = file.examples().unwrap().remove(0);
    assert_eq!(example.response.status, Some(201));
    assert_eq!(example.response.reason, "Created");
    assert_eq!(example.response.body, "{\n  \"id\": 7\n}");
    // Saving without a change leaves the file alone.
    file.set_example(0, &example).unwrap();
    file.save().unwrap();
    assert_eq!(fs::read_to_string(&beside).unwrap(), TOML);

    example.response.status = Some(202);
    example.response.reason = "Accepted".to_owned();
    file.set_example(0, &example).unwrap();
    file.save().unwrap();
    let after = fs::read_to_string(&beside).unwrap();
    let (gone, new) = changed(TOML, &after);
    assert_eq!(gone, ["status = 201"]);
    assert_eq!(new, ["status = 202"]);
    assert_eq!(file.examples().unwrap()[0], example);

    // Without examples left, the file beside it goes.
    file.remove_example(1).unwrap();
    file.remove_example(0).unwrap();
    file.save().unwrap();
    assert!(!beside.exists());
    assert!(path.exists());
}

#[test]
fn every_format_holds_the_same_examples() {
    let dir = tempfile::tempdir().unwrap();
    for mut file in files(dir.path()) {
        let path = file.path().to_path_buf();
        let at = path.display();
        let mut bodies = vec![
            Body::None,
            Body::Text("plain\n\n  text\n".to_owned()),
            Body::Xml("<a>\n  <b/>\n</a>".to_owned()),
            Body::Form(vec![pair("a", "1"), pair("b", "")]),
        ];
        bodies.push(Body::Multipart(vec![FormPart {
            name: "order".to_owned(),
            value: PartValue::Text("{\n  \"a\": 1\n}".to_owned()),
            content_type: Some("application/json".to_owned()),
            enabled: true,
            about: About::default(),
        }]));
        let mut all = Vec::new();
        for (i, body) in bodies.into_iter().enumerate() {
            let mut example = full(&format!("Example {i}"));
            example.request.body = body;
            all.push(example);
        }
        all.push(Example {
            name: "Bare: \"quoted\" # not a comment".to_owned(),
            ..Example::default()
        });
        let mut binary = full("Image");
        binary.response.content = ContentKind::Binary;
        binary.response.body = "iVBORw0KGgo=".to_owned();
        binary.response.status = None;
        binary.response.reason = String::new();
        all.push(binary);
        for (i, example) in all.iter().enumerate() {
            file.insert_example(i, example).unwrap();
        }
        assert_eq!(file.examples().unwrap(), all, "{at}");
        file.save().unwrap();
        let mut file = RequestFile::open(path.clone()).unwrap();
        assert_eq!(file.examples().unwrap(), all, "{at}");
        assert_eq!(file.request().url, "x", "{at}");

        // Every example turned into every other one.
        for i in 0..all.len() {
            for example in &all {
                file.set_example(i, example).unwrap();
                assert_eq!(&file.examples().unwrap()[i], example, "{at}");
            }
            file.set_example(i, &all[i]).unwrap();
        }
        assert_eq!(file.examples().unwrap(), all, "{at}");
        file.save().unwrap();
        let file = RequestFile::open(path.clone()).unwrap();
        assert_eq!(file.examples().unwrap(), all, "{at}");
    }
}

#[test]
fn examples_can_be_put_anywhere_and_moved() {
    let dir = tempfile::tempdir().unwrap();
    for mut file in files(dir.path()) {
        let at = file.path().display().to_string();
        for (index, name) in [(0, "b"), (0, "a"), (9, "d"), (2, "c")] {
            file.insert_example(index, &full(name)).unwrap();
        }
        assert_eq!(names(&file), ["a", "b", "c", "d"], "{at}");
        file.save().unwrap();
        file.move_example(0, 2).unwrap();
        assert_eq!(names(&file), ["b", "c", "a", "d"], "{at}");
        file.move_example(3, 0).unwrap();
        assert_eq!(names(&file), ["d", "b", "c", "a"], "{at}");
        file.save().unwrap();
        let path = file.path().to_path_buf();
        let mut file = RequestFile::open(path).unwrap();
        assert_eq!(names(&file), ["d", "b", "c", "a"], "{at}");
        assert_eq!(file.examples().unwrap()[3], full("a"), "{at}");
        file.remove_example(1).unwrap();
        assert_eq!(names(&file), ["d", "c", "a"], "{at}");
        // Moving there and back gives the same text.
        file.save().unwrap();
        let read = |file: &RequestFile| fs::read_to_string(file.examples_path()).unwrap();
        let before = read(&file);
        assert!(!before.contains("\n\n\n"), "{at}: {before}");
        file.move_example(0, 1).unwrap();
        file.move_example(1, 0).unwrap();
        file.save().unwrap();
        assert_eq!(read(&file), before, "{at}");
    }
}

#[test]
fn a_list_written_on_one_line_can_be_edited() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.butter");
    fs::write(&path, "method = \"GET\"\nurl = \"x\"\n").unwrap();
    let beside = dir.path().join("a.examples.toml");
    fs::write(
        &beside,
        "example = [{ name = \"A\", response = { status = 200 } }, { name = \"B\" }]\n",
    )
    .unwrap();
    let mut file = RequestFile::open(path).unwrap();
    assert_eq!(names(&file), ["A", "B"]);
    file.set_example(1, &full("C")).unwrap();
    file.save().unwrap();
    assert_eq!(names(&file), ["A", "C"]);
    assert_eq!(file.examples().unwrap()[1], full("C"));
}

#[test]
fn a_collection_lists_examples_and_they_follow_their_request() {
    let dir = tempfile::tempdir().unwrap();
    for format in [Format::Butter, Format::Bru, Format::OpenCollection] {
        let root = dir.path().join(format.extension());
        Collection::create(&root, "Shop", format).unwrap();
        let c = Collection::open(&root).unwrap();
        let path = c.create_request(Path::new(""), "Get order").unwrap();
        let mut file = RequestFile::open(root.join(&path)).unwrap();
        file.insert_example(0, &full("Missing")).unwrap();
        file.save().unwrap();

        let listed = |c: &Collection, path: &Path| {
            let requests = c.requests();
            let (_, entry) = requests.iter().find(|(_, e)| e.path == path).unwrap();
            entry.examples.clone()
        };
        let wanted = vec![ExampleSummary {
            name: "Missing".to_owned(),
            status: Some(404),
        }];
        let c = Collection::open(&root).unwrap();
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(listed(&c, &path), wanted);
        let copy = c.duplicate(&path).unwrap();
        let c = Collection::open(&root).unwrap();
        let renamed = c.rename(&path, "One order").unwrap();
        let c = Collection::open(&root).unwrap();
        assert_eq!(listed(&c, &copy), wanted);
        assert_eq!(listed(&c, &renamed), wanted);
        c.delete(&copy).unwrap();
        c.delete(&renamed).unwrap();
        assert!(!root.join(copy.with_extension(SUFFIX)).exists());
        assert!(!root.join(renamed.with_extension(SUFFIX)).exists());
    }
}

#[test]
fn a_broken_examples_file_is_a_problem_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    Collection::create(dir.path(), "Shop", Format::Butter).unwrap();
    let c = Collection::open(dir.path()).unwrap();
    let path = c.create_request(Path::new(""), "Get order").unwrap();
    let beside = path.with_extension(SUFFIX);
    fs::write(
        dir.path().join(&beside),
        "[[example]]\nname = \"A\"\n\n[example.response]\nstatus = \"ok\"\n",
    )
    .unwrap();
    let c = Collection::open(dir.path()).unwrap();
    assert_eq!(c.requests().len(), 1);
    assert_eq!(c.problems.len(), 1);
    assert_eq!(c.problems[0].path, beside);
    assert_eq!(c.problems[0].line, Some(5));
}

#[test]
fn text_that_looks_like_the_format_is_kept() {
    for (name, text) in [
        ("a.bru", "get {\n  url: x\n}\n"),
        ("a.yml", "info:\n  name: A\nhttp:\n  url: x\n"),
        ("missing/a.butter", "url = \"x\"\n"),
    ] {
        let mut example = full("[");
        example.description = Some("Sends\nrequest: {\n  a: 1\n}\nand reads it".to_owned());
        example.response.body = "}\n  }\nexample {\nresponse: {\n\"\"\"\n".to_owned();
        example.response.headers = vec![pair("X-Any", "[")];
        let mut file = unsaved(name, text);
        file.insert_example(0, &example).unwrap();
        assert_eq!(file.examples().unwrap(), [example.clone()], "{name}");
        if name != "missing/a.butter" {
            let again = unsaved(name, &file.text().unwrap());
            assert_eq!(again.examples().unwrap(), [example], "{name}");
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: 400,
        failure_persistence: None,
        ..Default::default()
    })]

    #[test]
    fn any_text_reads_back(
        body in "([ -~é]|[ {}'\"\\\\:~#]|\n){0,60}",
        description in "([a-z:'\"#{}~ ]|\n){0,20}",
        header in "[ -~]{0,20}",
    ) {
        let bodies = |file: &RequestFile| {
            file.examples().map(|all| all[0].clone()).map_err(|e| e.to_string())
        };
        let mut example = full("Any");
        example.response.body = body;
        let description = description.trim();
        example.description = (!description.is_empty()).then(|| description.to_owned());
        example.response.headers = vec![pair("X-Any", header.trim())];
        for (name, text) in [
            ("a.bru", "get {\n  url: x\n}\n"),
            ("a.yml", "info:\n  name: A\nhttp:\n  url: x\n"),
            ("missing/a.butter", "url = \"x\"\n"),
        ] {
            let mut file = unsaved(name, text);
            if file.insert_example(0, &example).is_err() {
                proptest::prop_assert!(name == "a.bru");
                continue;
            }
            proptest::prop_assert_eq!(bodies(&file), Ok(example.clone()), "{}", name);
            if name != "missing/a.butter" {
                let again = unsaved(name, &file.text().unwrap());
                proptest::prop_assert_eq!(bodies(&again), Ok(example.clone()), "{}", name);
            }
        }
    }
}

#[test]
fn an_example_is_shown_as_it_will_be_written() {
    let example = Example {
        name: "Gone".to_owned(),
        response: ExampleResponse {
            status: Some(410),
            reason: "Gone".to_owned(),
            content: ContentKind::Json,
            body: "{}".to_owned(),
            ..ExampleResponse::default()
        },
        ..Example::default()
    };
    let dir = tempfile::tempdir().unwrap();
    for (name, start) in [
        ("a.butter", "name = \"A\"\nurl = \"/a\"\n"),
        ("a.bru", "meta {\n  name: A\n}\n\nget {\n  url: /a\n}\n"),
        (
            "a.yml",
            "info:\n  name: A\nhttp:\n  method: GET\n  url: /a\n",
        ),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, start).unwrap();
        let mut file = RequestFile::open(&path).unwrap();
        let shown = file.example_text(&example).unwrap();
        assert!(!shown.contains("/a"), "{shown}");
        file.insert_example(0, &example).unwrap();
        file.save().unwrap();
        let written = fs::read_to_string(file.examples_path()).unwrap();
        assert!(written.contains(shown.trim()), "{shown}\n---\n{written}");
        // Those already there aren't shown.
        assert_eq!(file.example_text(&example).unwrap(), shown);
    }
}
