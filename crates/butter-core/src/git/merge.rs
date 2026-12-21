//! A conflicted request merged field by field: Git compares lines, but two
//! people who changed different parts of a request (one the URL, the other
//! a header) haven't really disagreed. The fields that differ are listed
//! with both sides; where only one side changed a field since the version
//! both started from, that side is taken without asking.

use std::path::Path;

use super::Side;
use crate::collection::{FileError, write_request};
use crate::model::Request;

/// A part of a request that is merged as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Method,
    Url,
    Params,
    PathParams,
    Headers,
    Body,
    Auth,
    Vars,
    Captures,
    Assertions,
    PreRequestScript,
    PostResponseScript,
    Tests,
    Docs,
    Settings,
}

impl Field {
    pub const ALL: [Field; 16] = [
        Field::Name,
        Field::Method,
        Field::Url,
        Field::Params,
        Field::PathParams,
        Field::Headers,
        Field::Body,
        Field::Auth,
        Field::Vars,
        Field::Captures,
        Field::Assertions,
        Field::PreRequestScript,
        Field::PostResponseScript,
        Field::Tests,
        Field::Docs,
        Field::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Field::Name => "Name",
            Field::Method => "Method",
            Field::Url => "URL",
            Field::Params => "Query parameters",
            Field::PathParams => "Path parameters",
            Field::Headers => "Headers",
            Field::Body => "Body",
            Field::Auth => "Auth",
            Field::Vars => "Variables",
            Field::Captures => "Captured values",
            Field::Assertions => "Assertions",
            Field::PreRequestScript => "Pre-request script",
            Field::PostResponseScript => "Post-response script",
            Field::Tests => "Tests",
            Field::Docs => "Docs",
            Field::Settings => "Settings",
        }
    }

    /// Whether `a` and `b` have the same value for this field.
    pub fn same(self, a: &Request, b: &Request) -> bool {
        match self {
            Field::Name => a.name == b.name,
            Field::Method => a.method == b.method,
            Field::Url => a.url == b.url,
            Field::Params => a.query == b.query,
            Field::PathParams => a.path_params == b.path_params,
            Field::Headers => a.headers == b.headers,
            Field::Body => a.body == b.body && a.kind == b.kind,
            Field::Auth => a.auth == b.auth,
            Field::Vars => a.vars_pre_request == b.vars_pre_request,
            Field::Captures => a.vars_post_response == b.vars_post_response,
            Field::Assertions => a.assertions == b.assertions,
            Field::PreRequestScript => a.script_pre_request == b.script_pre_request,
            Field::PostResponseScript => a.script_post_response == b.script_post_response,
            Field::Tests => a.tests == b.tests,
            Field::Docs => a.docs == b.docs,
            Field::Settings => a.settings == b.settings,
        }
    }

    /// Gives `to` the value `from` has for this field.
    pub fn copy(self, from: &Request, to: &mut Request) {
        match self {
            Field::Name => to.name.clone_from(&from.name),
            Field::Method => to.method = from.method,
            Field::Url => to.url.clone_from(&from.url),
            Field::Params => to.query.clone_from(&from.query),
            Field::PathParams => to.path_params.clone_from(&from.path_params),
            Field::Headers => to.headers.clone_from(&from.headers),
            Field::Body => {
                to.body.clone_from(&from.body);
                to.kind = from.kind;
            }
            Field::Auth => to.auth.clone_from(&from.auth),
            Field::Vars => to.vars_pre_request.clone_from(&from.vars_pre_request),
            Field::Captures => to.vars_post_response.clone_from(&from.vars_post_response),
            Field::Assertions => to.assertions.clone_from(&from.assertions),
            Field::PreRequestScript => to.script_pre_request.clone_from(&from.script_pre_request),
            Field::PostResponseScript => {
                to.script_post_response
                    .clone_from(&from.script_post_response);
            }
            Field::Tests => to.tests.clone_from(&from.tests),
            Field::Docs => to.docs.clone_from(&from.docs),
            Field::Settings => to.settings.clone_from(&from.settings),
        }
    }

    /// The field's value as text to read: as Butter's file format writes
    /// it, so both sides read alike whatever format the file is in.
    pub fn text(self, request: &Request) -> String {
        let plain = |text: &Option<String>| text.clone().unwrap_or_default();
        match self {
            Field::Name => request.name.clone(),
            Field::Method => request
                .method
                .map(|m| m.as_str().to_owned())
                .unwrap_or_default(),
            Field::Url => request.url.clone(),
            Field::PreRequestScript => plain(&request.script_pre_request),
            Field::PostResponseScript => plain(&request.script_post_response),
            Field::Tests => plain(&request.tests),
            Field::Docs => plain(&request.docs),
            _ => {
                let mut only = Request {
                    name: "x".to_owned(),
                    ..Request::default()
                };
                self.copy(request, &mut only);
                write_request(Path::new("x.butter"), "", &only)
                    .map(|t| t.trim().to_owned())
                    .unwrap_or_default()
            }
        }
    }
}

/// A field the two sides disagree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disagreement {
    pub field: Field,
    /// The side that changed it while the other kept it as it was, when
    /// that is so: taking it loses nothing.
    pub changed_by: Option<Side>,
}

/// The fields where `ours` and `theirs` differ, given the version both
/// started from, when there is one.
pub fn disagreements(
    ours: &Request,
    theirs: &Request,
    base: Option<&Request>,
) -> Vec<Disagreement> {
    Field::ALL
        .into_iter()
        .filter(|f| !f.same(ours, theirs))
        .map(|field| {
            let changed_by = base.and_then(|base| {
                if field.same(base, ours) {
                    Some(Side::Theirs)
                } else if field.same(base, theirs) {
                    Some(Side::Ours)
                } else {
                    None
                }
            });
            Disagreement { field, changed_by }
        })
        .collect()
}

/// Our request with the fields in `taken` from theirs.
pub fn merged(ours: &Request, theirs: &Request, taken: &[Field]) -> Request {
    let mut request = ours.clone();
    for field in taken {
        field.copy(theirs, &mut request);
    }
    request
}

/// The text of the merged file: our file's text, with only the fields that
/// differ rewritten, so its comments and layout stay.
///
/// # Errors
///
/// Returns why our side's text can't be read.
pub fn merged_text(path: &Path, ours_text: &str, request: &Request) -> Result<String, FileError> {
    write_request(path, ours_text, request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::read_request;

    const BASE: &str = r#"name = "List"
method = "GET"
url = "{{baseUrl}}/orders"

headers = [
  { name = "Accept", value = "application/json" },
]
"#;

    fn request(text: &str) -> Request {
        read_request(Path::new("list.butter"), text).unwrap()
    }

    #[test]
    fn fields_changed_on_one_side_take_that_side() {
        let base = request(BASE);
        let ours = request(&BASE.replace("/orders", "/orders?all=1"));
        let theirs = request(
            &BASE
                .replace("application/json", "text/plain")
                .replace("\"List\"", "\"All\""),
        );
        let found = disagreements(&ours, &theirs, Some(&base));
        assert_eq!(
            found,
            [
                Disagreement {
                    field: Field::Name,
                    changed_by: Some(Side::Theirs)
                },
                Disagreement {
                    field: Field::Url,
                    changed_by: Some(Side::Ours)
                },
                Disagreement {
                    field: Field::Headers,
                    changed_by: Some(Side::Theirs)
                },
            ]
        );
        let request = merged(&ours, &theirs, &[Field::Name, Field::Headers]);
        assert_eq!(request.name, "All");
        assert_eq!(request.url, "{{baseUrl}}/orders?all=1");
        assert_eq!(request.headers[0].value, "text/plain");

        // Both changed the URL: neither is taken for you.
        let theirs = request_with_url("/users");
        let found = disagreements(&ours, &theirs, Some(&base));
        assert_eq!(found[0].changed_by, None);
    }

    fn request_with_url(path: &str) -> Request {
        request(&BASE.replace("/orders", path))
    }

    #[test]
    fn the_merged_file_keeps_our_layout() {
        let ours_text = format!("# Our comment\n{BASE}");
        let ours = request(&ours_text);
        let theirs = request(&BASE.replace("GET", "POST"));
        let text = merged_text(
            Path::new("list.butter"),
            &ours_text,
            &merged(&ours, &theirs, &[Field::Method]),
        )
        .unwrap();
        assert!(text.starts_with("# Our comment\n"), "{text}");
        assert!(text.contains("method = \"POST\""), "{text}");
    }

    #[test]
    fn values_read_alike_whatever_the_format() {
        let request = request(BASE);
        assert_eq!(Field::Url.text(&request), "{{baseUrl}}/orders");
        let headers = Field::Headers.text(&request);
        assert!(headers.contains("Accept"), "{headers}");
        assert!(!headers.contains("name = \"x\""), "{headers}");
        assert_eq!(Field::Tests.text(&request), "");
    }
}
