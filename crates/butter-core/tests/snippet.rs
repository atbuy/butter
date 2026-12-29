//! Requests written as code: cURL, HTTPie, fetch and Python.

use std::path::Path;

use butter_core::collection::Collection;
use butter_core::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, FormPart, KeyValue, Method, PartValue, Request,
};
use butter_core::prepare::Context;
use butter_core::secrets::{MemoryStore, SecretStore};
use butter_core::snippet::{self, Language, Options};
use butter_core::vars::Variables;

fn shop() -> Collection {
    Collection::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/collections/shop"))
        .unwrap()
}

/// The request at `path` (or `request` in its place) with its folders,
/// written as `options` says, in the Staging environment, whose password
/// is `s3cret`.
fn write(path: &str, request: Option<Request>, options: Options) -> String {
    let collection = shop();
    let (folders, entry) = collection
        .requests()
        .into_iter()
        .find(|(_, e)| e.path == Path::new(path))
        .unwrap();
    let request = request.unwrap_or_else(|| entry.request.clone());
    let store = MemoryStore::new();
    store.set("Staging", "password", "s3cret").unwrap();
    let vars = Variables::for_request(
        &collection,
        &folders,
        &request,
        collection.environment("Staging"),
        &store,
    );
    let context = Context {
        collection: &collection,
        folders: &folders,
        reach: butter_core::prepare::Reach::Everything,
    };
    snippet::write(&request, context, &vars, options).unwrap()
}

fn filled(language: Language) -> Options {
    Options {
        language,
        fill_variables: true,
        show_secrets: false,
    }
}

#[test]
fn curl_with_inherited_headers_and_auth() {
    assert_eq!(
        write("orders/create-order.bru", None, filled(Language::Curl)),
        "curl https://api.staging.example.com/orders \\
  --header 'Accept: application/json' \\
  --header 'X-Team: orders' \\
  --header 'Content-Type: application/json' \\
  --header 'Authorization: Bearer {{token}}' \\
  --data-raw '{
  \"sku\": \"TPS-001\",
  \"qty\": 3
}'
"
    );
}

#[test]
fn secrets_stay_as_placeholders_unless_asked_for() {
    let hidden = write("auth/login.bru", None, filled(Language::Curl));
    assert_eq!(
        hidden,
        "curl https://api.staging.example.com/auth/login \\
  --header 'Accept: application/json' \\
  --data-urlencode username=ada \\
  --data-urlencode 'password={{password}}'
"
    );
    let shown = write(
        "auth/login.bru",
        None,
        Options {
            show_secrets: true,
            ..filled(Language::Curl)
        },
    );
    assert!(
        shown.contains("--data-urlencode password=s3cret"),
        "{shown}"
    );
}

#[test]
fn variables_can_be_kept() {
    let kept = write(
        "orders/create-order.bru",
        None,
        Options {
            fill_variables: false,
            show_secrets: true,
            ..filled(Language::Httpie)
        },
    );
    assert!(
        kept.starts_with("http POST '{{baseUrl}}/orders' \\\n"),
        "{kept}"
    );
}

#[test]
fn every_language() {
    let request = |language| write("orders/create-order.bru", None, filled(language));
    assert_eq!(
        request(Language::Httpie),
        "http POST https://api.staging.example.com/orders \\
  --raw '{
  \"sku\": \"TPS-001\",
  \"qty\": 3
}' \\
  Accept:application/json \\
  X-Team:orders \\
  Content-Type:application/json \\
  'Authorization:Bearer {{token}}'
"
    );
    assert_eq!(
        request(Language::Fetch),
        "const response = await fetch(\"https://api.staging.example.com/orders\", {
  method: \"POST\",
  headers: {
    \"Accept\": \"application/json\",
    \"X-Team\": \"orders\",
    \"Content-Type\": \"application/json\",
    \"Authorization\": \"Bearer {{token}}\",
  },
  body: `{
  \"sku\": \"TPS-001\",
  \"qty\": 3
}`,
});

console.log(response.status);
console.log(await response.text());
"
    );
    assert_eq!(
        request(Language::Python),
        "import requests

response = requests.post(
    \"https://api.staging.example.com/orders\",
    headers={
        \"Accept\": \"application/json\",
        \"X-Team\": \"orders\",
        \"Content-Type\": \"application/json\",
        \"Authorization\": \"Bearer {{token}}\",
    },
    data='''{
  \"sku\": \"TPS-001\",
  \"qty\": 3
}'''.encode(),
)

print(response.status_code)
print(response.text)
"
    );
}

/// A request at the top level, so only the collection's settings apply.
fn upload() -> Request {
    Request {
        name: "Upload".into(),
        method: Some(Method::Put),
        url: "{{baseUrl}}/files".into(),
        body: Body::Multipart(vec![
            FormPart {
                name: "note".into(),
                value: PartValue::Text("@not-a-file".into()),
                content_type: None,
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "picture".into(),
                value: PartValue::Files(vec!["img/cat.png".into()]),
                content_type: Some("image/png".into()),
                enabled: true,
                about: About::default(),
            },
        ]),
        auth: Auth::Inherit,
        ..Request::default()
    }
}

#[test]
fn multipart_forms_and_basic_auth() {
    let root = shop().root;
    let cat = root.join("img/cat.png").to_string_lossy().into_owned();
    let curl = write("health.bru", Some(upload()), filled(Language::Curl));
    assert_eq!(
        curl,
        format!(
            "curl https://api.staging.example.com/files \\
  --request PUT \\
  --header 'Accept: application/json' \\
  --user 'ada:{{{{password}}}}' \\
  --form-string note=@not-a-file \\
  --form 'picture=@{cat};type=image/png'
"
        )
    );
    let fetch = write("health.bru", Some(upload()), filled(Language::Fetch));
    assert!(fetch.starts_with("import { openAsBlob } from \"node:fs\";\n\nconst form = new FormData();\nform.append(\"note\", \"@not-a-file\");\n"), "{fetch}");
    assert!(
        fetch.contains(&format!(
            "form.append(\"picture\", await openAsBlob(\"{cat}\", {{ type: \"image/png\" }}), \"cat.png\");"
        )),
        "{fetch}"
    );
    assert!(
        fetch.contains("\"Authorization\": \"Basic \" + btoa(\"ada:{{password}}\"),"),
        "{fetch}"
    );
    let python = write("health.bru", Some(upload()), filled(Language::Python));
    assert!(python.contains("response = requests.put(\n"), "{python}");
    assert!(
        python.contains(&format!(
            "        (\"picture\", (\"cat.png\", open(\"{cat}\", \"rb\"), \"image/png\")),"
        )),
        "{python}"
    );
    assert!(
        python.contains("    auth=(\"ada\", \"{{password}}\"),\n"),
        "{python}"
    );
    let httpie = write("health.bru", Some(upload()), filled(Language::Httpie));
    assert!(httpie.contains("  --multipart \\\n"), "{httpie}");
    assert!(httpie.contains("  note=@not-a-file \\\n"), "{httpie}");
}

#[test]
fn what_a_language_cant_send_is_noted() {
    let digest = Request {
        method: Some(Method::Get),
        url: "https://x.test/a".into(),
        auth: Auth::Digest {
            username: "u".into(),
            password: "p".into(),
        },
        ..Request::default()
    };
    let fetch = write("health.bru", Some(digest.clone()), filled(Language::Fetch));
    assert!(
        fetch.starts_with(
            "// Digest auth is left out: fetch can't answer the server's challenge.\n"
        ),
        "{fetch}"
    );
    let curl = write("health.bru", Some(digest.clone()), filled(Language::Curl));
    assert!(curl.contains("  --digest \\\n  --user u:p"), "{curl}");
    let python = write("health.bru", Some(digest), filled(Language::Python));
    assert!(
        python.starts_with("import requests\nfrom requests.auth import HTTPDigestAuth\n"),
        "{python}"
    );

    let oauth = Request {
        url: "https://x.test/".into(),
        auth: Auth::OAuth2 { fields: vec![] },
        ..Request::default()
    };
    let curl = write("health.bru", Some(oauth), filled(Language::Curl));
    assert!(
        curl.starts_with("# OAuth 2.0 tokens aren't fetched yet"),
        "{curl}"
    );
}

#[test]
fn other_bodies_and_methods() {
    let key = Request {
        method: Some(Method::Head),
        url: "https://x.test/a?b=1".into(),
        auth: Auth::ApiKey {
            key: "api_key".into(),
            value: "k 1".into(),
            placement: ApiKeyPlacement::Query,
        },
        ..Request::default()
    };
    assert_eq!(
        write("health.bru", Some(key), filled(Language::Curl)),
        "curl 'https://x.test/a?b=1&api_key=k+1' \\\n  --head \\\n  --header 'Accept: application/json'\n"
    );
    let file = Request {
        method: Some(Method::Post),
        url: "https://x.test/up".into(),
        body: Body::File(vec![BodyFile {
            path: "/tmp/data.bin".into(),
            content_type: None,
            enabled: true,
        }]),
        auth: Auth::None,
        headers: vec![KeyValue::new("X-Id", "it's")],
        ..Request::default()
    };
    assert_eq!(
        write("health.bru", Some(file.clone()), filled(Language::Curl)),
        "curl https://x.test/up \\
  --header 'Accept: application/json' \\
  --header 'X-Id: it'\\''s' \\
  --header 'Content-Type: application/octet-stream' \\
  --data-binary @/tmp/data.bin
"
    );
    let httpie = write("health.bru", Some(file.clone()), filled(Language::Httpie));
    assert!(httpie.ends_with("  < /tmp/data.bin\n"), "{httpie}");
    let python = write("health.bru", Some(file), filled(Language::Python));
    assert!(
        python.contains("    data=open(\"/tmp/data.bin\", \"rb\"),\n"),
        "{python}"
    );

    let graphql = Request {
        method: Some(Method::Post),
        url: "https://x.test/graphql".into(),
        body: Body::GraphQl {
            query: "{ me { id } }".into(),
            variables: String::new(),
        },
        auth: Auth::None,
        ..Request::default()
    };
    let curl = write("health.bru", Some(graphql), filled(Language::Curl));
    assert!(
        curl.ends_with("  --data-raw '{\"query\": \"{ me { id } }\", \"variables\": null}'\n"),
        "{curl}"
    );

    let custom = Request {
        method: Some(Method::Trace),
        url: "https://x.test/dav".into(),
        auth: Auth::None,
        ..Request::default()
    };
    let python = write("health.bru", Some(custom.clone()), filled(Language::Python));
    assert!(
        python.contains("response = requests.request(\n    \"TRACE\",\n"),
        "{python}"
    );
    let curl = write("health.bru", Some(custom), filled(Language::Curl));
    assert!(curl.contains("  --request TRACE"), "{curl}");
}
