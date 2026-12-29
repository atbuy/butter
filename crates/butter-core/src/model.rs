//! What a request, a folder and an environment contain, independent of the
//! file format they were read from.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// A name and value that can be switched off without deleting it, such as a
/// header, a query parameter or a variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyValue {
    pub name: String,
    pub value: String,
    pub enabled: bool,
    pub about: About,
}

/// What a parameter, header or variable is for, as the API's documentation
/// says or the user wrote.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct About {
    pub description: String,
    /// The type of its value, such as `integer`; empty when not known.
    pub kind: String,
    /// The API doesn't work without it.
    pub required: bool,
}

impl About {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Its type and whether it is required, in words: `integer, required`.
    pub fn facts(&self) -> String {
        match (self.kind.as_str(), self.required) {
            (kind, false) => kind.to_owned(),
            ("", true) => "required".to_owned(),
            (kind, true) => format!("{kind}, required"),
        }
    }

    /// Reads [`About::facts`], when the type is one Butter writes.
    pub(crate) fn from_facts(facts: &str) -> Option<Self> {
        let (kind, required) = match facts.strip_suffix("required") {
            Some("") => ("", true),
            Some(kind) => (kind.strip_suffix(", ")?, true),
            None => (facts, false),
        };
        (kind.is_empty() || is_kind(kind)).then(|| Self {
            description: String::new(),
            kind: kind.to_owned(),
            required,
        })
    }

    /// All of it as one text, for files with room only for a description:
    /// `Integer, required. The most to return.`
    pub fn as_text(&self) -> String {
        let facts = self.facts();
        let mut chars = facts.chars();
        let Some(first) = chars.next() else {
            return self.description.clone();
        };
        let facts = format!("{}{}.", first.to_uppercase(), chars.as_str());
        if self.description.is_empty() {
            facts
        } else {
            format!("{facts} {}", self.description)
        }
    }

    /// Reads [`About::as_text`]. Text that doesn't start that way is all
    /// description.
    pub fn from_text(text: &str) -> Self {
        let (facts, description) = match text.split_once(". ") {
            Some(parts) => parts,
            None => (text.strip_suffix('.').unwrap_or_default(), ""),
        };
        let mut chars = facts.chars();
        let facts = chars
            .next()
            .map_or_default(|c| format!("{}{}", c.to_lowercase(), chars.as_str()));
        Self::from_facts(&facts)
            .map(|about| Self {
                description: description.to_owned(),
                ..about
            })
            .filter(|about| about.as_text() == text)
            .unwrap_or_else(|| Self {
                description: text.to_owned(),
                ..Self::default()
            })
    }
}

/// Whether `kind` is a type as API descriptions name them, such as
/// `integer`, `string (date-time)`, `array of string` or `string or integer`.
fn is_kind(kind: &str) -> bool {
    kind.split(" or ").all(|mut kind| {
        while let Some(item) = kind.strip_prefix("array of ") {
            kind = item;
        }
        let (kind, format) = match kind.split_once(" (") {
            Some((kind, format)) => (kind, format.strip_suffix(')')),
            None => (kind, Some("x")),
        };
        let plain = |f: &str| {
            !f.is_empty()
                && f.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        };
        format.is_some_and(plain)
            && matches!(
                kind,
                "string" | "integer" | "number" | "boolean" | "object" | "array" | "file"
            )
    })
}

impl KeyValue {
    /// An enabled pair.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            enabled: true,
            about: About::default(),
        }
    }

    /// Gives pairs edited where descriptions don't show, such as in a URL or
    /// as text, those of the pairs they were: the ones with their names, or
    /// for a renamed pair the one in its place with its value.
    pub fn keep_about<'a>(
        existing: impl IntoIterator<Item = &'a Self>,
        edited: impl IntoIterator<Item = &'a mut Self>,
    ) {
        let mut left: Vec<Option<&Self>> = existing.into_iter().map(Some).collect();
        if left.iter().flatten().all(|p| p.about.is_empty()) {
            return;
        }
        let mut edited: Vec<&mut Self> = edited.into_iter().collect();
        let same = left.len() == edited.len();
        let mut renamed = Vec::new();
        for (ix, pair) in edited.iter_mut().enumerate() {
            let was = left
                .iter_mut()
                .find(|p| p.is_some_and(|p| p.name == pair.name));
            match was.and_then(Option::take) {
                Some(was) => pair.about.clone_from(&was.about),
                None => renamed.push(ix),
            }
        }
        for ix in renamed.into_iter().filter(|_| same) {
            if let Some(was) = left[ix].filter(|p| p.value == edited[ix].value) {
                edited[ix].about.clone_from(&was.about);
            }
        }
    }
}

/// An HTTP method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    Connect,
    Trace,
}

impl Method {
    /// Every method, in the order menus show them.
    pub const ALL: [Method; 9] = [
        Method::Get,
        Method::Post,
        Method::Put,
        Method::Patch,
        Method::Delete,
        Method::Head,
        Method::Options,
        Method::Connect,
        Method::Trace,
    ];

    /// Whether it only reads: `GET`, `HEAD` or `OPTIONS`.
    pub fn is_safe(self) -> bool {
        matches!(self, Self::Get | Self::Head | Self::Options)
    }

    /// The method as sent on the wire, such as `GET`.
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
            Method::Connect => "CONNECT",
            Method::Trace => "TRACE",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The error returned when text isn't an HTTP method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMethod(pub String);

impl fmt::Display for UnknownMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not an HTTP method", self.0)
    }
}

impl std::error::Error for UnknownMethod {}

impl FromStr for Method {
    type Err = UnknownMethod;

    /// Parses a method in any letter case.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Method::ALL
            .into_iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(s))
            .ok_or_else(|| UnknownMethod(s.to_owned()))
    }
}

/// Whether a request is plain HTTP or GraphQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestKind {
    #[default]
    Http,
    GraphQl,
}

/// The body of a request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Body {
    #[default]
    None,
    Json(String),
    Text(String),
    Xml(String),
    Sparql(String),
    /// `application/x-www-form-urlencoded` fields.
    Form(Vec<KeyValue>),
    /// `multipart/form-data` parts.
    Multipart(Vec<FormPart>),
    GraphQl {
        query: String,
        variables: String,
    },
    /// A file sent as the whole body: the first enabled one of these.
    File(Vec<BodyFile>),
    /// A body type this version of Butter doesn't know. Kept so it isn't lost.
    Unknown(String),
}

/// One part of a multipart form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormPart {
    pub name: String,
    pub value: PartValue,
    /// The `Content-Type` of this part, when set explicitly.
    pub content_type: Option<String>,
    pub enabled: bool,
    pub about: About,
}

/// A file that can be sent as the whole body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyFile {
    /// The file, relative to the collection unless absolute.
    pub path: PathBuf,
    /// The `Content-Type` to send it with, when set explicitly.
    pub content_type: Option<String>,
    pub enabled: bool,
}

/// The value of a multipart form part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartValue {
    Text(String),
    /// One or more files, with paths relative to the collection.
    Files(Vec<PathBuf>),
}

/// Where an API key is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApiKeyPlacement {
    #[default]
    Header,
    Query,
}

/// How a request authenticates.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Auth {
    #[default]
    None,
    /// Use the folder's or collection's auth.
    Inherit,
    Basic {
        username: String,
        password: String,
    },
    Bearer {
        token: String,
    },
    Digest {
        username: String,
        password: String,
    },
    Ntlm {
        username: String,
        password: String,
        domain: String,
    },
    Wsse {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        placement: ApiKeyPlacement,
    },
    AwsV4 {
        access_key_id: String,
        secret_access_key: String,
        session_token: String,
        service: String,
        region: String,
        profile_name: String,
    },
    /// OAuth 2.0. The fields depend on the grant type and are read as they are.
    OAuth2 {
        fields: Vec<KeyValue>,
    },
    /// An auth type this version of Butter doesn't know. Kept so it isn't lost.
    Unknown {
        mode: String,
        fields: Vec<KeyValue>,
    },
}

/// A request, as stored in a collection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request {
    pub name: String,
    pub kind: RequestKind,
    /// The position within its folder, when set.
    pub seq: Option<u32>,
    /// Labels for choosing which requests a run takes, such as `smoke`.
    pub tags: Vec<String>,
    pub method: Option<Method>,
    pub url: String,
    pub query: Vec<KeyValue>,
    pub path_params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: Body,
    pub auth: Auth,
    /// Variables set before the request is sent.
    pub vars_pre_request: Vec<KeyValue>,
    /// Variables captured from the response.
    pub vars_post_response: Vec<KeyValue>,
    /// Declarative checks, such as `res.status: eq 200`.
    pub assertions: Vec<KeyValue>,
    pub script_pre_request: Option<String>,
    pub script_post_response: Option<String>,
    pub tests: Option<String>,
    /// Python scripts, beside a `.butter` file; `.bru` files can't hold them.
    pub python: PythonScripts,
    pub docs: Option<String>,
    /// Per-request options, such as URL encoding.
    pub settings: Vec<KeyValue>,
}

/// A named response kept with a request, and the request that gives it.
/// Kept to show what an API answers; sending never changes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Example {
    pub name: String,
    pub description: Option<String>,
    pub request: ExampleRequest,
    pub response: ExampleResponse,
}

impl ExampleRequest {
    /// The parts of a request that an example of it keeps.
    pub fn of(request: &Request) -> Self {
        // What the parameters are for is the request's to say.
        let bare = |pairs: &[KeyValue]| -> Vec<KeyValue> {
            pairs
                .iter()
                .map(|p| KeyValue {
                    enabled: p.enabled,
                    ..KeyValue::new(&p.name, &p.value)
                })
                .collect()
        };
        Self {
            method: request.method,
            url: request.url.clone(),
            query: bare(&request.query),
            path_params: bare(&request.path_params),
            headers: bare(&request.headers),
            body: match &request.body {
                Body::Form(fields) => Body::Form(bare(fields)),
                Body::Multipart(parts) => Body::Multipart(
                    parts
                        .iter()
                        .map(|p| FormPart {
                            about: About::default(),
                            ..p.clone()
                        })
                        .collect(),
                ),
                body => body.clone(),
            },
        }
    }
}

/// The request of an [`Example`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExampleRequest {
    pub method: Option<Method>,
    pub url: String,
    pub query: Vec<KeyValue>,
    pub path_params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: Body,
}

/// The response of an [`Example`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExampleResponse {
    pub status: Option<u16>,
    /// The text after the status, such as `Not Found`.
    pub reason: String,
    pub headers: Vec<KeyValue>,
    pub content: ContentKind,
    /// The body as text; Base64 when `content` is binary.
    pub body: String,
}

impl ExampleResponse {
    /// The media type its headers give, or the usual one for its body.
    pub fn media(&self) -> &str {
        self.headers
            .iter()
            .find(|h| h.enabled && h.name.eq_ignore_ascii_case("content-type"))
            .map(|h| h.value.split(';').next().unwrap_or_default().trim())
            .filter(|media| !media.is_empty())
            .unwrap_or_else(|| self.content.media())
    }
}

/// What the body of an example's response is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ContentKind {
    Json,
    #[default]
    Text,
    Xml,
    Html,
    /// Bytes, kept as Base64.
    Binary,
    /// A kind this version of Butter doesn't know. Kept so it isn't lost.
    Other(String),
}

impl ContentKind {
    /// The name every file format has for it.
    pub fn as_str(&self) -> &str {
        match self {
            ContentKind::Json => "json",
            ContentKind::Text => "text",
            ContentKind::Xml => "xml",
            ContentKind::Html => "html",
            ContentKind::Binary => "binary",
            ContentKind::Other(kind) => kind,
        }
    }

    /// The kind a media type such as `application/json; charset=utf-8` has.
    pub fn of_media(media: &str) -> Self {
        let media = media.split(';').next().unwrap_or_default().trim();
        let media = media.to_ascii_lowercase();
        if media.contains("/json") || media.ends_with("+json") {
            ContentKind::Json
        } else if media == "text/html" || media == "application/xhtml+xml" {
            ContentKind::Html
        } else if media.ends_with("/xml") || media.ends_with("+xml") {
            ContentKind::Xml
        } else if media.is_empty()
            || media.starts_with("text/")
            || ["javascript", "yaml", "x-www-form-urlencoded", "graphql"]
                .iter()
                .any(|text| media.contains(text))
        {
            ContentKind::Text
        } else {
            ContentKind::Binary
        }
    }

    /// The media type a body of this kind has when nothing says otherwise.
    pub fn media(&self) -> &'static str {
        match self {
            ContentKind::Json => "application/json",
            ContentKind::Text | ContentKind::Other(_) => "text/plain",
            ContentKind::Xml => "application/xml",
            ContentKind::Html => "text/html",
            ContentKind::Binary => "application/octet-stream",
        }
    }

    /// The kind with this name; text when it is empty.
    pub fn from_name(name: &str) -> Self {
        match name.trim() {
            "json" => ContentKind::Json,
            "" | "text" => ContentKind::Text,
            "xml" => ContentKind::Xml,
            "html" => ContentKind::Html,
            "binary" => ContentKind::Binary,
            other => ContentKind::Other(other.to_owned()),
        }
    }
}

/// Settings a collection or folder passes down to the requests inside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Defaults {
    pub headers: Vec<KeyValue>,
    pub auth: Auth,
    pub vars_pre_request: Vec<KeyValue>,
    pub vars_post_response: Vec<KeyValue>,
    pub script_pre_request: Option<String>,
    pub script_post_response: Option<String>,
    pub tests: Option<String>,
    /// Python scripts, beside a `.butter` file; `.bru` files can't hold them.
    pub python: PythonScripts,
    pub docs: Option<String>,
}

/// The Python scripts of a request, folder or collection, kept in the files
/// beside its `.butter` file (`get-user.pre.py`, `folder.test.py`, …).
/// They run after the JavaScript ones of the same phase and level.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PythonScripts {
    pub pre_request: Option<String>,
    pub post_response: Option<String>,
    pub tests: Option<String>,
}

impl PythonScripts {
    pub fn is_empty(&self) -> bool {
        self.pre_request.is_none() && self.post_response.is_none() && self.tests.is_none()
    }

    /// The scripts as pre-request, post-response, tests.
    pub fn as_array(&self) -> [Option<&String>; 3] {
        [
            self.pre_request.as_ref(),
            self.post_response.as_ref(),
            self.tests.as_ref(),
        ]
    }
}

/// A variable in an environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    /// The value. Empty for a secret whose value isn't stored in the file.
    pub value: String,
    pub enabled: bool,
    /// A secret's value is kept out of the collection files.
    pub secret: bool,
}

/// A named set of variables, such as `local` or `production`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub name: String,
    /// The colour it is told apart by, as the file has it: usually
    /// `#RRGGBB`, though a file can hold any text.
    pub color: Option<String>,
    pub variables: Vec<Variable>,
}

impl Environment {
    /// `text` as a colour to keep: trimmed, and `None` when it is empty or
    /// wouldn't fit on a line.
    pub fn color_from(text: &str) -> Option<String> {
        let text = text.trim();
        (!text.is_empty() && !text.contains(char::is_control)).then(|| text.to_owned())
    }

    /// The value of an enabled variable.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.variables
            .iter()
            .find(|v| v.enabled && v.name == name)
            .map(|v| v.value.as_str())
    }
}
