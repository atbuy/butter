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
}

impl KeyValue {
    /// An enabled pair.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            enabled: true,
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
