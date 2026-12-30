//! Comparing a request and its response with the API descriptions of other
//! environments than the one it was sent to: whether it would work there
//! too. Only the copies there are of those are read, and nothing is sent.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::schema::UNKNOWN;
use super::{Link, MATCHES, Problem, Specification, Specifications, links};
use crate::assertions::AssertionResult;
use crate::collection::Collection;
use crate::history::MASK;
use crate::http::Exchange;
use crate::model::Request;
use crate::vars::mask_secrets;

/// How a request and its response compare with the description of another
/// environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Elsewhere {
    pub environment: String,
    /// The version of its description, when it says one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<Unlike>,
    /// What couldn't be compared, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Something sent or answered that the description doesn't have so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unlike {
    /// Where: `req.query.limit`, `res.body[0].total`, or an operation, such
    /// as `GET /orders`, that isn't there.
    pub place: String,
    /// What is wrong, such as `expected text, got 73.5`.
    pub message: String,
    /// Whether it wouldn't work there. A field that is sent for nothing is
    /// only worth knowing.
    #[serde(default)]
    pub breaks: bool,
}

/// How a request went with the description of another environment, in short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fit {
    pub environment: String,
    /// How many differences wouldn't work there.
    #[serde(default)]
    pub differences: usize,
    /// Nothing differs, but not everything could be compared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
}

impl Elsewhere {
    pub fn in_short(&self) -> Fit {
        Fit {
            environment: self.environment.clone(),
            differences: self.differences.iter().filter(|one| one.breaks).count(),
            unsure: self.fits() && !self.notes.is_empty(),
        }
    }

    /// Whether it would work there.
    pub fn fits(&self) -> bool {
        !self.differences.iter().any(|one| one.breaks)
    }

    /// The outcome as assertions, where a difference counts as a failure:
    /// one that passed, or one for each that breaks.
    pub fn assertions(&self) -> Vec<AssertionResult> {
        let result = |target: &str, operator: &str, message: Option<&str>| AssertionResult {
            target: target.to_owned(),
            operator: operator.to_owned(),
            expected: format!("{}'s specification", self.environment),
            passed: message.is_none(),
            actual: None,
            message: message.map(str::to_owned),
            location: None,
        };
        if self.fits() {
            return vec![result("the request and response", "match", None)];
        }
        self.differences
            .iter()
            .filter(|one| one.breaks)
            .map(|one| result(&one.place, MATCHES, Some(&one.message)))
            .collect()
    }

    /// What is worth knowing beside [`Self::assertions`].
    pub fn remarks(&self) -> Vec<String> {
        let whose = format!("{}'s specification", self.environment);
        self.differences
            .iter()
            .filter(|one| !one.breaks)
            .map(|one| format!("{} isn't in {whose}", one.place))
            .chain(self.notes.iter().map(|note| format!("{whose}: {note}")))
            .collect()
    }
}

/// The descriptions of other environments to compare with.
#[derive(Debug)]
pub struct Others {
    /// Those of the environment requests are sent to.
    own: Arc<Specifications>,
    list: Vec<Other>,
    missing: Vec<Missing>,
    problems: Vec<String>,
    counted: bool,
}

/// A copy an environment doesn't have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub environment: String,
    /// The address it is a copy of, as it is written.
    pub address: String,
}

#[derive(Debug)]
struct Other {
    environment: String,
    /// By the folder they are for, those deepest inside first.
    found: Vec<(PathBuf, Copy)>,
}

#[derive(Debug)]
enum Copy {
    /// It is the same everywhere, so there is nothing to compare.
    Same,
    Missing,
    Unreadable(String),
    Here(Box<Specification>),
}

/// Whether a request can be compared with the description of an environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// It can, with the version its copy says.
    Here(Option<String>),
    /// It has no copy yet.
    Missing,
    /// Its copy can't be used, and why.
    Unreadable(String),
}

impl Other {
    fn at(&self, path: &Path) -> Option<&Copy> {
        let mut found = self.found.iter();
        let (_, copy) = found.find(|(dir, _)| path.starts_with(dir))?;
        Some(copy)
    }
}

impl Others {
    /// Those of `environments`, for requests sent with `environment`, which
    /// is left out of them. One without a copy of its own isn't compared
    /// with: see [`Self::missing`].
    pub fn of<'n>(
        collection: &Collection,
        environment: Option<&str>,
        environments: impl IntoIterator<Item = &'n str>,
    ) -> Self {
        let own = Specifications::of_environment(collection, environment);
        Self::beside(Arc::new(own), collection, environment, environments)
    }

    /// As [`Self::of`], where those of `environment` were read already.
    pub fn beside<'n>(
        own: Arc<Specifications>,
        collection: &Collection,
        environment: Option<&str>,
        environments: impl IntoIterator<Item = &'n str>,
    ) -> Self {
        let mut links = links(collection);
        links.sort_by_key(|(dir, _)| std::cmp::Reverse(dir.components().count()));
        let mut out = Self {
            own,
            list: Vec::new(),
            missing: Vec::new(),
            problems: Vec::new(),
            counted: false,
        };
        for name in environments {
            let Some(name) = collection.environment(name).map(|e| e.name.clone()) else {
                continue;
            };
            let is_own = environment.is_some_and(|own| own.eq_ignore_ascii_case(&name));
            if is_own || out.list.iter().any(|other| other.environment == name) {
                continue;
            }
            let mut found = Vec::new();
            for (dir, link) in &links {
                let read = match link {
                    Link::Address(address) if address.per_environment() => {
                        match address.read_copy(&name) {
                            Ok(Some(specification)) => Copy::Here(Box::new(specification)),
                            Ok(None) => {
                                out.missing.push(Missing {
                                    environment: name.clone(),
                                    address: address.text.clone(),
                                });
                                Copy::Missing
                            }
                            Err(why) => {
                                out.problems.push(why.clone());
                                Copy::Unreadable(why)
                            }
                        }
                    }
                    _ => Copy::Same,
                };
                found.push((dir.clone(), read));
            }
            out.list.push(Other {
                environment: name,
                found,
            });
        }
        out
    }

    /// Has a difference that breaks fail the request.
    #[must_use]
    pub fn counted(mut self) -> Self {
        self.counted = true;
        self
    }

    pub(crate) fn is_counted(&self) -> bool {
        self.counted
    }

    /// The copies that aren't there.
    pub fn missing(&self) -> &[Missing] {
        &self.missing
    }

    /// Why copies that are there can't be used.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The environments the request at `path` could be compared with: none
    /// when its description is the same for all of them.
    pub fn standing(&self, path: &Path) -> Vec<(&str, Standing)> {
        self.list
            .iter()
            .filter_map(|other| {
                let standing = match other.at(path)? {
                    Copy::Same => return None,
                    Copy::Missing => Standing::Missing,
                    Copy::Unreadable(why) => Standing::Unreadable(why.clone()),
                    Copy::Here(specification) => Standing::Here(specification.version()),
                };
                Some((other.environment.as_str(), standing))
            })
            .collect()
    }

    /// Compares the request at `path`, as it was sent and answered, with
    /// each. None of `secrets` is in what it says.
    pub fn check(
        &self,
        path: &Path,
        request: &Request,
        exchange: &Exchange,
        secrets: &[String],
    ) -> Vec<Elsewhere> {
        self.check_with(|_| true, path, request, exchange, secrets)
    }

    /// As [`Self::check`], only with the environments that are `wanted`.
    pub fn check_with(
        &self,
        wanted: impl Fn(&str) -> bool,
        path: &Path,
        request: &Request,
        exchange: &Exchange,
        secrets: &[String],
    ) -> Vec<Elsewhere> {
        let Some(sent) = exchange.hops.first().map(|hop| &hop.request) else {
            return Vec::new();
        };
        let method = request.method.map_or("GET", |m| m.as_str());
        // The same operation, not one that happens to be like it.
        let own = self.own.operation_for(path, request, Some(&sent.url));
        let own = own.map(|(_, operation)| operation.name());
        let hide = |text: &str| mask_secrets(text, secrets, MASK);
        let unlike = |problem: &Problem, breaks: bool| Unlike {
            place: hide(&problem.place),
            message: hide(&problem.text()),
            breaks,
        };
        let mut out = Vec::new();
        for other in self.list.iter().filter(|o| wanted(&o.environment)) {
            let Some(Copy::Here(specification)) = other.at(path) else {
                continue;
            };
            let mut one = Elsewhere {
                environment: other.environment.clone(),
                version: specification.version(),
                ..Elsewhere::default()
            };
            let operation = match &own {
                Some(name) => specification.operation_like(name),
                None => specification
                    .operation_for(method, &request.url)
                    .or_else(|| specification.operation_for(method, &sent.url)),
            };
            match (operation, &own) {
                (Some(operation), _) => {
                    let asked = specification.check_sent(&operation, sent, secrets);
                    let answered =
                        specification.check_hiding(&operation, exchange.response(), secrets);
                    let breaking = asked.problems.iter().chain(&answered.problems);
                    one.differences = breaking.map(|p| unlike(p, true)).collect();
                    let unknown = asked.unknown.iter().map(|p| unlike(p, false));
                    one.differences.extend(unknown);
                    let notes = asked.notes.iter().chain(&answered.notes);
                    one.notes = notes.map(|note| hide(note)).collect();
                    one.notes.dedup();
                }
                (None, Some(name)) => one.differences.push(Unlike {
                    place: name.clone(),
                    message: UNKNOWN.to_owned(),
                    breaks: true,
                }),
                // Nobody knows of it, so nothing differs.
                (None, None) => one.notes.push(
                    "the request isn't compared: no operation has its method and path".to_owned(),
                ),
            }
            out.push(one);
        }
        out
    }
}
