//! Hiding values from AI agents, in everything they are told.

use std::collections::BTreeSet;

use regex::Regex;
use serde_json::Value as Json;

use crate::secret_check;
use crate::vars::mask_secrets;

/// What a hidden value is shown as.
pub const HIDDEN: &str = "[hidden by Butter]";

/// Headers and fields hidden whatever the user chose.
const ALWAYS: [&str; 6] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "password",
    "passwd",
];

/// Shorter values are hidden only where their name is beside them: hiding
/// every `1` would spoil what is shown.
const SHORTEST: usize = 6;

/// Long enough not to be an ordinary word by chance, such as a secret of
/// `test`: for text that is written back, and for answers long after.
pub const DISTINCT: usize = 8;

/// What to hide: values, wherever they turn up, and names of headers and
/// fields, whatever their value.
#[derive(Debug, Clone)]
pub struct Hide {
    names: Vec<String>,
    /// `name: value`, `"name": "value"`, `name=value` and `<name>value</name>`.
    pairs: Option<Regex>,
    values: BTreeSet<String>,
}

impl Hide {
    /// Hides the headers and fields named in `names`, and those that always
    /// are, such as passwords and cookies.
    pub fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let names: Vec<String> = ALWAYS
            .into_iter()
            .chain(names)
            .map(|name| name.trim().to_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        let any = names
            .iter()
            .map(|name| regex::escape(name))
            .collect::<Vec<_>>()
            .join("|");
        // Quotes may be escaped, as in a script's log of a JSON text.
        let pairs = Regex::new(&format!(
            r#"(?i)(?P<name>(?:^|[^\w-])(?:{any})(?:\\*["'])?\s*[:=]\s*|<(?:{any})(?:\s[^>]*)?>)(?P<value>\\*"[^"]*"|\\*'[^']*'|\{{\{{[^}}]*\}}\}}|(?:Basic|Bearer|Digest)\s+[^\s"'<>]+|[^\s"',;&<>{{}}\[\]\\]+)"#
        ))
        .ok();
        Self {
            names,
            pairs,
            values: BTreeSet::new(),
        }
    }

    /// Hides a secret's value, also as it is written inside JSON and
    /// addresses.
    pub fn secret(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        let quoted = Json::from(value).to_string();
        self.values.insert(quoted[1..quoted.len() - 1].to_owned());
        self.values.extend(
            url::form_urlencoded::byte_serialize(value.as_bytes())
                .map(str::to_owned)
                .reduce(|a, b| a + &b),
        );
        self.values.insert(
            percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
        self.values.insert(value.to_owned());
    }

    /// Hides a value a server sent under a hidden name, unless it is too
    /// short to tell from others.
    fn found(&mut self, value: &str) {
        let value = value.trim();
        // A variable without a value is sent as it is written.
        if value.len() >= SHORTEST && !value.contains("{{") {
            self.secret(value);
        }
    }

    fn is_name(&self, name: &str) -> bool {
        let name = name.trim().to_lowercase();
        self.names.contains(&name)
    }

    /// Takes the values of hidden headers, so that they are hidden also
    /// where a script or a body repeats them.
    pub fn learn_headers<'a>(&mut self, headers: impl IntoIterator<Item = &'a (String, String)>) {
        for (name, value) in headers {
            if !self.is_name(name) {
                continue;
            }
            let name = name.to_lowercase();
            if name == "set-cookie" {
                if let Some(cookie) = crate::cookies::parse_set_cookie(value) {
                    self.found(&cookie.value);
                }
            } else if name == "cookie" {
                for pair in value.split(';') {
                    self.found(pair.split_once('=').map_or(pair, |(_, value)| value));
                }
            } else {
                self.found(value);
                // Without the scheme of `Bearer …`.
                if let Some((_, credentials)) = value.trim().split_once(' ') {
                    self.found(credentials);
                }
            }
        }
    }

    /// Takes the values of a JSON body's hidden fields, as
    /// [`Self::learn_headers`] does.
    pub fn learn_body(&mut self, body: &[u8]) {
        if let Ok(json) = serde_json::from_slice::<Json>(body) {
            self.learn_json(&json, false);
        }
    }

    fn learn_json(&mut self, json: &Json, hidden: bool) {
        match json {
            Json::Object(fields) => {
                for (name, value) in fields {
                    self.learn_json(value, hidden || self.is_name(name));
                }
            }
            Json::Array(items) => {
                for item in items {
                    self.learn_json(item, hidden);
                }
            }
            Json::String(text) if hidden => self.found(text),
            Json::Number(number) if hidden => self.found(&number.to_string()),
            _ => {}
        }
    }

    /// The values hidden, for what is shown later.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.values.iter().map(String::as_str)
    }

    /// Hides values taken before, as [`Self::values`] gave them.
    pub fn values_again(&mut self, values: impl IntoIterator<Item = String>) {
        self.values.extend(values);
    }

    /// `text` with only the known values hidden, unless they are short: for
    /// tests, which an agent writes back.
    pub fn known(&self, text: &str) -> String {
        self.mask(text, DISTINCT)
    }

    fn mask(&self, text: &str, shortest: usize) -> String {
        let values: Vec<String> = self
            .values
            .iter()
            .filter(|value| value.len() >= shortest)
            .cloned()
            .collect();
        mask_secrets(text, &values, HIDDEN)
    }

    /// Whether `target`, such as `res.body.user.password`, leads to a hidden
    /// field.
    pub fn names(&self, target: &str) -> bool {
        target
            .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
            .any(|part| self.is_name(part))
    }

    /// `text` with everything hidden: known values, those beside a hidden
    /// name, and what has the shape of a key or token.
    pub fn text(&self, text: &str) -> String {
        self.all(text, true)
    }

    /// Like [`Self::text`], for the YAML of a specification: what is on the
    /// lines below `password:` describes the field, and is no value of it.
    pub fn outline(&self, text: &str) -> String {
        self.all(text, false)
    }

    fn all(&self, text: &str, across_lines: bool) -> String {
        let mut text = self.mask(text, 1);
        if let Some(pairs) = &self.pairs {
            text = pairs
                .replace_all(&text, |found: &regex::Captures<'_>| {
                    let value = &found["value"];
                    let bare = value.trim_matches(['\\', '"', '\'']);
                    // A variable's name says nothing about its value.
                    if bare.is_empty()
                        || is_variable(bare)
                        || value.contains(HIDDEN)
                        || (!across_lines && found["name"].trim_start().contains('\n'))
                    {
                        return found[0].to_owned();
                    }
                    let quote = value.find(bare).map_or("", |at| &value[..at]);
                    format!("{}{quote}{HIDDEN}{quote}", &found["name"])
                })
                .into_owned();
        }
        let shapes: Vec<String> = secret_check::check_text("", &text, &[])
            .into_iter()
            .map(|finding| finding.value)
            .filter(|value| !value.contains(HIDDEN))
            .collect();
        mask_secrets(&text, &shapes, HIDDEN)
    }

    /// The value of the header or field `name`, hidden when it should be.
    pub fn value_of(&self, name: &str, value: &str) -> String {
        if self.is_name(name) && !value.is_empty() && !is_variable(value) {
            HIDDEN.to_owned()
        } else {
            self.text(value)
        }
    }

    /// A body, with hidden fields hidden whole, lists and objects included.
    pub fn body(&self, body: &str) -> String {
        if let Ok(mut json) = serde_json::from_str::<Json>(body)
            && self.hide_fields(&mut json)
            && let Ok(text) = serde_json::to_string_pretty(&json)
        {
            return self.text(&text);
        }
        self.text(body)
    }

    fn hide_fields(&self, json: &mut Json) -> bool {
        let mut changed = false;
        match json {
            Json::Object(fields) => {
                for (name, value) in fields {
                    if self.is_name(name) && !value.is_null() {
                        if !value.as_str().is_some_and(is_variable) {
                            *value = Json::from(HIDDEN);
                            changed = true;
                        }
                    } else {
                        changed |= self.hide_fields(value);
                    }
                }
            }
            Json::Array(items) => {
                for item in items {
                    changed |= self.hide_fields(item);
                }
            }
            _ => {}
        }
        changed
    }
}

/// Whether `text` is one `{{variable}}` and nothing else, perhaps after a
/// scheme such as `Bearer`.
fn is_variable(text: &str) -> bool {
    let text = text.trim();
    let text = text
        .split_once(' ')
        .map_or(text, |(_, credentials)| credentials.trim());
    text.strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
        .is_some_and(|name| !name.contains(['{', '}']))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hide() -> Hide {
        let mut hide = Hide::new(["sessionId", "X-Api-Key"]);
        hide.secret("s3cret/\"key\"");
        hide
    }

    #[test]
    fn secrets_are_hidden_in_every_form() {
        let hide = hide();
        for text in [
            "a s3cret/\"key\" b",
            r#"{"a": "s3cret/\"key\""}"#,
            "http://x.test/?k=s3cret%2F%22key%22",
        ] {
            let shown = hide.text(text);
            assert!(shown.contains(HIDDEN), "{shown}");
            assert!(!shown.contains("s3cret"), "{shown}");
        }
    }

    #[test]
    fn a_specification_keeps_what_describes_a_field() {
        let mut hide = hide();
        hide.secret("hunter2-hunter2");
        let schema = "properties:\n  password:\n    type: string\n";
        assert_eq!(hide.outline(schema), schema);
        assert!(hide.text(schema).contains(HIDDEN));
        let example = "example:\n  password: letmein\n  other: hunter2-hunter2\n";
        let shown = hide.outline(example);
        assert!(
            !shown.contains("letmein") && !shown.contains("hunter2"),
            "{shown}"
        );
    }

    #[test]
    fn named_values_are_hidden_wherever_they_are() {
        let hide = hide();
        for text in [
            r#"{"sessionId": "abc"}"#,
            r#"{"sessionid":123}"#,
            r#"expected {\"sessionId\":\"abc\"} to be empty"#,
            "sessionId=abc&x=1",
            "x-api-key: abc",
            "<sessionId>abc</sessionId>",
            "Authorization: Bearer abc",
            "password=abc",
        ] {
            let shown = hide.text(text);
            assert!(shown.contains(HIDDEN), "{text}: {shown}");
            assert!(!shown.contains("abc") && !shown.contains("123"), "{shown}");
        }
        // Not other names that hold one, and not a variable.
        for text in [
            r#"{"passwordChangedAt": "today"}"#,
            r#"{"password": "{{password}}"}"#,
            "Authorization: Bearer {{token}}",
            "no password here",
        ] {
            assert_eq!(hide.text(text), text);
        }
    }

    #[test]
    fn hidden_fields_are_hidden_whole() {
        let shown = hide().body(r#"{"user": {"sessionId": {"part": ["one", 2]}}, "id": 7}"#);
        assert!(!shown.contains("one") && !shown.contains("part"), "{shown}");
        assert!(shown.contains("\"id\": 7"), "{shown}");
        // One without any stays as it was sent.
        assert_eq!(hide().body("{\"id\":  7}"), "{\"id\":  7}");
    }

    #[test]
    fn what_a_server_sends_is_hidden_later_too() {
        let mut hide = hide();
        hide.learn_headers(&[("Set-Cookie".into(), "sid=longcookie; Path=/".into())]);
        hide.learn_body(br#"{"sessionId": "longsession", "n": 1}"#);
        hide.learn_headers(&[("Authorization".into(), "Bearer {{token}}".into())]);
        assert_eq!(hide.text("{{token}} is missing"), "{{token}} is missing");
        assert_eq!(
            hide.text("got longcookie and longsession"),
            format!("got {HIDDEN} and {HIDDEN}")
        );
        assert_eq!(
            hide.known(r#"expect(res.body.sessionId).to.equal("x")"#),
            r#"expect(res.body.sessionId).to.equal("x")"#
        );
    }

    #[test]
    fn tokens_are_known_by_their_shape() {
        let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let shown = hide().text(&format!("{{\"token\": \"{token}\"}}"));
        assert_eq!(shown, format!("{{\"token\": \"{HIDDEN}\"}}"));
    }
}
