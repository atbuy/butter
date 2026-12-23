//! Variable layers and placeholder resolution.

use std::fs;
use std::path::{Path, PathBuf};

use butter_core::collection::Collection;
use butter_core::secrets::{MemoryStore, SecretStore};
use butter_core::vars::{Issue, Layer, Source, Variables, mask_secrets};

fn shop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/collections/shop")
}

/// The variables for one request of the sample collection.
fn vars_for(name: &str, environment: &str, secrets: &dyn SecretStore) -> Variables {
    let collection = Collection::open(shop()).unwrap();
    let (folders, entry) = collection
        .requests()
        .into_iter()
        .find(|(_, r)| r.request.name == name)
        .unwrap();
    Variables::for_request(
        &collection,
        &folders,
        &entry.request,
        collection.environment(environment),
        secrets,
    )
}

#[test]
fn more_specific_layers_win() {
    let vars = vars_for("List orders", "local", &MemoryStore::new());
    // pageSize: collection 50, folder 20.
    let (value, source) = vars.get("pageSize").unwrap();
    assert_eq!(value.value, "20");
    assert_eq!(source, &Source::Folder(PathBuf::from("orders")));
    // apiVersion only in the collection, baseUrl only in the environment.
    assert_eq!(vars.get("apiVersion").unwrap().1, &Source::Collection);
    assert_eq!(
        vars.get("baseUrl").unwrap().1,
        &Source::Environment("local".into())
    );
    assert_eq!(vars.get("status").unwrap().1, &Source::Request);

    // Outside the Orders folder, the collection value applies.
    let vars = vars_for("Health check", "local", &MemoryStore::new());
    assert_eq!(vars.get("pageSize").unwrap().0.value, "50");
}

#[test]
fn resolves_placeholders_inside_values() {
    let vars = vars_for("List orders", "local", &MemoryStore::new());
    let resolved = vars.resolve("{{ordersUrl}}?limit={{pageSize}}&status={{ status }}");
    assert_eq!(
        resolved.text,
        "http://localhost:8080/v1/orders?limit=20&status=open"
    );
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
}

#[test]
fn missing_variables_stay_as_written_and_are_reported_once() {
    let vars = vars_for("Health check", "local", &MemoryStore::new());
    let resolved = vars.resolve("{{baseUrl}}/{{nope}}/{{nope}}/{{also_missing}}");
    assert_eq!(
        resolved.text,
        "http://localhost:8080/{{nope}}/{{nope}}/{{also_missing}}"
    );
    assert_eq!(resolved.missing(), ["nope", "also_missing"]);
}

#[test]
fn text_that_is_not_a_placeholder_is_left_alone() {
    let mut vars = Variables::new();
    vars.push(Layer::new(Source::Collection).with("a", "1"));
    for text in [
        "{{}}",
        "{{ }}",
        "{{a b}}",
        "{{unclosed",
        "}}{{a",
        "{ {a} }",
        "{\"json\": {\"nested\": {}}}",
    ] {
        let resolved = vars.resolve(text);
        assert_eq!(resolved.text, text);
        assert!(resolved.issues.is_empty(), "{text}: {:?}", resolved.issues);
    }
    assert_eq!(vars.resolve("{{{a}}}").text, "{1}");
}

#[test]
fn cycles_are_reported_instead_of_looping() {
    let mut vars = Variables::new();
    vars.push(
        Layer::new(Source::Collection)
            .with("a", "<{{b}}>")
            .with("b", "[{{a}}]")
            .with("self", "{{self}}"),
    );
    let resolved = vars.resolve("{{a}} {{self}}");
    assert_eq!(resolved.text, "<[{{a}}]> {{self}}");
    assert_eq!(
        resolved.issues,
        [Issue::Cycle("a".into()), Issue::Cycle("self".into())]
    );
}

#[test]
fn secrets_come_from_the_store_and_can_be_masked() {
    let store = MemoryStore::new();
    store.set("Staging", "password", "s3cret-pass").unwrap();
    let vars = vars_for("Log in", "Staging", &store);
    let (value, _) = vars.get("password").unwrap();
    assert!(value.secret);

    let resolved = vars.resolve("user={{username}}&pass={{password}}");
    assert_eq!(resolved.text, "user=ada&pass=s3cret-pass");
    assert_eq!(resolved.secrets, ["s3cret-pass"]);
    assert_eq!(resolved.masked("••••"), "user=ada&pass=••••");
}

#[test]
fn a_secret_with_no_value_is_reported_with_where_to_set_it() {
    let vars = vars_for("Log in", "Staging", &MemoryStore::new());
    let resolved = vars.resolve("pass={{password}}");
    assert_eq!(resolved.text, "pass={{password}}");
    assert_eq!(
        resolved.issues,
        [Issue::SecretUnavailable {
            name: "password".into(),
            reason: "not set on this machine (stored in memory)".into()
        }]
    );
    assert_eq!(
        resolved.issues[0].to_string(),
        "secret {{password}} has no value: not set on this machine (stored in memory)"
    );
}

#[test]
fn secrets_reached_through_other_variables_are_still_masked() {
    let mut vars = Variables::new();
    let mut env = Layer::new(Source::Environment("x".into()));
    env.set("token", "abc123", true);
    vars.push(env);
    vars.push(Layer::new(Source::Request).with("auth", "Bearer {{token}}"));
    let resolved = vars.resolve("Authorization: {{auth}}");
    assert_eq!(resolved.masked("***"), "Authorization: Bearer ***");
}

#[test]
fn masking_hides_longer_secrets_whole() {
    let text = "key=abcdef and abc";
    let masked = mask_secrets(text, &["abc".into(), "abcdef".into(), String::new()], "*");
    assert_eq!(masked, "key=* and *");
}

#[test]
fn disabled_environment_variables_are_not_used() {
    let vars = vars_for("Health check", "Staging", &MemoryStore::new());
    assert!(vars.get("debug").is_none());
}

#[test]
fn process_env_reads_the_collection_dotenv_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bruno.json"), "{}").unwrap();
    fs::write(
        dir.path().join("ping.bru"),
        "get {\n  url: {{process.env.API_HOST}}/ping\n}\n",
    )
    .unwrap();
    fs::write(
        dir.path().join(".env"),
        "# comment\nAPI_HOST=https://from-dotenv.example\nQUOTED=\"two words\"\n",
    )
    .unwrap();
    let collection = Collection::open(dir.path()).unwrap();
    let (folders, entry) = collection.requests()[0].clone();
    let vars = Variables::for_request(
        &collection,
        &folders,
        &entry.request,
        None,
        &MemoryStore::new(),
    );
    assert_eq!(
        vars.resolve(&entry.request.url).text,
        "https://from-dotenv.example/ping"
    );
    assert_eq!(vars.resolve("{{process.env.QUOTED}}").text, "two words");
    assert_eq!(
        vars.resolve("{{process.env.BUTTER_SURELY_UNSET_9F2}}")
            .missing(),
        ["process.env.BUTTER_SURELY_UNSET_9F2"]
    );
}

#[test]
fn placeholders_are_found_where_resolve_finds_them() {
    use butter_core::vars::placeholders;
    let text = "{{base}}/a/{{ id }}?q={{{x}}}&b={{not a name}}&c={{open";
    let found: Vec<_> = placeholders(text)
        .into_iter()
        .map(|p| (&text[p.range], p.name))
        .collect();
    assert_eq!(
        found,
        [
            ("{{base}}", "base".to_owned()),
            ("{{ id }}", "id".to_owned()),
            ("{{x}}", "x".to_owned()),
        ]
    );
    assert_eq!(placeholders("no braces"), []);
}

#[test]
fn the_placeholder_being_typed_is_found_at_the_caret() {
    use butter_core::vars::open_placeholder;
    let at = |text: &str| {
        let cursor = text.find('|').unwrap();
        let text = text.replace('|', "");
        open_placeholder(&text, cursor).map(|o| {
            (
                text[o.typed.clone()].to_owned(),
                text[o.replace.clone()].to_owned(),
            )
        })
    };
    assert_eq!(at("x {{ba|"), Some(("ba".into(), "ba".into())));
    assert_eq!(at("{{|}}"), Some((String::new(), "}}".into())));
    assert_eq!(
        at("{{ba|seUrl}}/x"),
        Some(("ba".into(), "baseUrl}}".into()))
    );
    assert_eq!(
        at("{{process.env.TO|"),
        Some(("process.env.TO".into(), "process.env.TO".into()))
    );
    assert_eq!(at("{{a b|"), None);
    assert_eq!(at("{a|"), None);
    assert_eq!(at("{{a}}|"), None);
    assert_eq!(at("é{{é|"), Some(("é".into(), "é".into())));
}

#[test]
fn dynamic_values_are_new_each_time_and_a_variable_of_that_name_wins() {
    let mut vars = Variables::new();
    vars.push(Layer::new(Source::Collection).with("id", "{{$uuid}}"));
    let resolved = vars.resolve("{{$uuid}} {{id}} {{$timestamp}} {{$nope}}");
    let parts: Vec<&str> = resolved.text.split(' ').collect();
    assert_eq!(parts[0].len(), 36);
    assert_eq!(parts[1].len(), 36);
    assert_ne!(parts[0], parts[1]);
    assert!(parts[2].parse::<u64>().is_ok());
    assert_eq!(parts[3], "{{$nope}}");
    assert_eq!(resolved.missing(), ["$nope"]);
    let names: Vec<&str> = resolved.generated.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["$uuid", "$uuid", "$timestamp"]);
    assert_eq!(resolved.generated[0].1, parts[0]);

    vars.push(Layer::new(Source::Request).with("$uuid", "fixed"));
    let resolved = vars.resolve("{{$uuid}}");
    assert_eq!(resolved.text, "fixed");
    assert_eq!(resolved.generated, Vec::<(String, String)>::new());
}
