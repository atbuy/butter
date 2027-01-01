//! Answering requests as the API of a collection would: from the saved
//! examples of its requests, and from its API description.
//!
//! [`Mock::answer`] looks for, in this order:
//!
//! 1. the answer the caller asks for in a `Prefer` header;
//! 2. the one chosen with [`Mock::choose`];
//! 3. the example saved from the same address;
//! 4. the request's first successful example, or else its first;
//! 5. the first successful response of the API description.
//!
//! [`server`] answers over HTTP; nothing else here uses the network.

mod add;
mod detour;
mod path;
pub mod server;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::collection::{Collection, Folder, RequestEntry, RequestFile};
use crate::history::MASK;
use crate::model::{ContentKind, Example, ExampleResponse, Method, Request};
use crate::secrets::MemoryStore;
use crate::specification::{Operation, Specification, Specifications};
use crate::vars::Variables;
pub use add::Missing;
pub use detour::{Answering, Detour};
use path::{Alike, Pattern};

/// Headers the server sets by itself, or that would be wrong for a body
/// sent as it is.
const LEFT_OUT: [&str; 7] = [
    "connection",
    "content-encoding",
    "content-length",
    "date",
    "keep-alive",
    "trailer",
    "transfer-encoding",
];

/// Sent for a secret an example hides. Letters, as programs put the token
/// they get in a header, which can't have the mask in it.
const HIDDEN: &str = "hidden";

/// What answers the requests of a collection, or of an API description.
#[derive(Debug, Clone, Default)]
pub struct Mock {
    routes: Vec<Route>,
    problems: Vec<String>,
    /// The servers of the API: `https://api.shop.example`.
    own: BTreeSet<String>,
}

/// A request of the collection, or an operation it has no request for.
#[derive(Debug, Clone)]
pub struct Route {
    pub name: String,
    /// In capitals.
    pub method: String,
    /// With its parameters in braces: `/orders/{id}`.
    pub path: String,
    /// The request's file, relative to the collection.
    pub request: Option<PathBuf>,
    pub examples: Vec<Example>,
    pub described: Vec<Described>,
    choice: Option<Choice>,
    /// The request's own address.
    own: Option<Pattern>,
    /// The address of its operation.
    operation: Option<Pattern>,
}

/// A response the API description gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    /// As the description has it: `200`, `4XX` or `default`.
    pub code: String,
    pub name: String,
    pub response: ExampleResponse,
}

/// An answer to always give.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Choice {
    /// The saved example with this name.
    Example(String),
    /// What the API description has for this status.
    Status(u16),
}

/// An answer a route has, to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub choice: Choice,
    /// The status it is sent with.
    pub status: u16,
}

/// A request to answer.
#[derive(Debug, Clone, Copy, Default)]
pub struct Received<'a> {
    pub method: &'a str,
    /// The path and query, such as `/orders?page=2`.
    pub target: &'a str,
    /// The value of its `Prefer` header, such as `code=404`.
    pub prefer: Option<&'a str>,
}

/// Where an answer is from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The saved example with this name.
    Example(String),
    Specification,
}

/// Why it was this answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    BestMatch,
    /// See [`Mock::choose`].
    Chosen,
    /// The caller asked for it.
    Asked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Its place in [`Mock::routes`].
    pub route: usize,
    pub origin: Origin,
    pub reason: Reason,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Why a request has no answer. Routes are places in [`Mock::routes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// Nothing has its method and path.
    NoMatch { closest: Option<usize> },
    /// The request has no example, and isn't in an API description.
    NoAnswer { route: usize },
    /// The caller asked for an answer there isn't, such as `code=418`.
    NotFound { route: usize, asked: String },
}

impl Unanswered {
    /// Why, as sentences: `Nothing answers GET /ordrs. The closest is
    /// GET /orders.`
    pub fn text(&self, mock: &Mock, received: &Received<'_>) -> String {
        let name = |route: usize| mock.routes.get(route).map_or("", |r| r.name.as_str());
        match self {
            Unanswered::NoMatch { closest } => {
                let path = received.target.split('?').next().unwrap_or_default();
                let mut text = format!("Nothing answers {} {path}.", received.method);
                if let Some(route) = closest.and_then(|ix| mock.routes.get(ix)) {
                    let _ = write!(text, " The closest is {} {}.", route.method, route.path);
                }
                text
            }
            Unanswered::NoAnswer { route } => format!(
                "{} has no example, and isn't in an API description.",
                name(*route)
            ),
            Unanswered::NotFound { route, asked } => {
                format!("{} has no answer with {asked}.", name(*route))
            }
        }
    }
}

/// What answered a request, in short.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Answered {
    /// The saved example with this name.
    Example(String),
    Specification,
    /// Nothing, as no request is like it.
    NoMatch,
    /// Nothing, as the request has no answer, or not the one asked for.
    NoAnswer,
}

impl Answered {
    pub fn of(outcome: &Result<Answer, Unanswered>) -> Self {
        match outcome {
            Ok(answer) => match &answer.origin {
                Origin::Example(name) => Answered::Example(name.clone()),
                Origin::Specification => Answered::Specification,
            },
            Err(Unanswered::NoMatch { .. }) => Answered::NoMatch,
            Err(_) => Answered::NoAnswer,
        }
    }
}

/// One of a route's answers.
#[derive(Clone, Copy)]
enum Found<'a> {
    Example(&'a Example),
    Described(&'a Described, u16),
}

/// A route that fits a request, and how well.
struct Fit {
    route: usize,
    /// By its operation's address if it has one, so that requests of one
    /// operation are together.
    alike: Alike,
    /// By its own address.
    own: Option<Alike>,
}

impl Mock {
    /// What answers the requests of `collection`: its examples, and what
    /// `specifications` say.
    pub fn of(collection: &Collection, specifications: &Specifications) -> Self {
        let mut mock = Self {
            problems: specifications.problems().map(str::to_owned).collect(),
            ..Self::default()
        };
        let mut bases = Bases::new(collection);
        let mut with_request = HashSet::new();
        for (folders, entry) in collection.requests() {
            let operation = specifications.operation_of(entry, None);
            if let Some((specification, operation)) = &operation {
                with_request.insert((specification.file().to_path_buf(), operation.name()));
            }
            let examples = mock.examples(collection, entry);
            let own = bases.pattern(&folders, entry);
            mock.routes
                .push(Route::of_request(entry, examples, own, operation));
        }
        mock.own = bases.servers();
        for (_, specification) in specifications.all() {
            mock.own
                .extend(specification.servers().iter().filter_map(|s| server_of(s)));
            for operation in specification.operations() {
                let key = (specification.file().to_path_buf(), operation.name());
                if with_request.insert(key) {
                    mock.routes
                        .push(Route::of_operation(specification, &operation));
                }
            }
        }
        mock
    }

    /// What answers the operations of `specification`.
    pub fn of_specification(specification: &Specification) -> Self {
        Self {
            routes: specification
                .operations()
                .iter()
                .map(|operation| Route::of_operation(specification, operation))
                .collect(),
            ..Self::default()
        }
    }

    /// Whether `url` is on a server of the API: one the collection's requests
    /// go to, with any environment, or one of its API description.
    fn is_own(&self, url: &str) -> bool {
        server_of(url).is_some_and(|server| self.own.contains(&server))
    }

    /// The examples of a request. Those that can't be read are a problem,
    /// and don't keep the rest from answering.
    fn examples(&mut self, collection: &Collection, entry: &RequestEntry) -> Vec<Example> {
        if entry.examples.is_empty() {
            return Vec::new();
        }
        let read = RequestFile::open(collection.root.join(&entry.path))
            .and_then(|request| request.examples());
        read.unwrap_or_else(|err| {
            self.problems.push(err.to_string());
            Vec::new()
        })
    }

    /// The collection's requests in their order, then the operations
    /// without one.
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// What couldn't be read, and so doesn't answer.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Always gives this answer for a route, or the best match again with
    /// `None`. Says whether the route has it; if not, nothing changes.
    pub fn choose(&mut self, route: usize, choice: Option<Choice>) -> bool {
        let Some(route) = self.routes.get_mut(route) else {
            return false;
        };
        let has = choice.as_ref().is_none_or(|c| route.chosen(c).is_some());
        if has {
            route.choice = choice;
        }
        has
    }

    /// Makes the answers in `choices`, by [`Route::key`], those always given,
    /// and the best match that of the other routes. One that isn't there is
    /// passed over.
    pub fn choose_all(&mut self, choices: &BTreeMap<String, Choice>) {
        for route in &mut self.routes {
            route.choice = choices
                .get(&route.key())
                .filter(|choice| route.chosen(choice).is_some())
                .cloned();
        }
    }

    /// The answer to a request.
    ///
    /// # Errors
    ///
    /// Returns why there is none.
    pub fn answer(&self, received: &Received<'_>) -> Result<Answer, Unanswered> {
        let (path, query) = path::split(received.target);
        let fits = self.fits(received.method, &path);
        let Some(first) = fits.first() else {
            let closest = self.closest(received.method, &path);
            return Err(Unanswered::NoMatch { closest });
        };
        if let Some(asked) = received.prefer.and_then(Asked::read) {
            return self
                .asked(&fits, &asked, &path, &query)
                .map(|(route, found)| Self::reply(route, found, Reason::Asked))
                .ok_or_else(|| Unanswered::NotFound {
                    route: first.route,
                    asked: asked.text(),
                });
        }
        let chosen = fits
            .iter()
            .filter(|fit| fit.alike == first.alike)
            .find_map(|fit| {
                let route = &self.routes[fit.route];
                Some((fit.route, route.chosen(route.choice.as_ref()?)?))
            });
        if let Some((route, found)) = chosen {
            return Ok(Self::reply(route, found, Reason::Chosen));
        }
        self.same_address(&fits, &path, &query, |_| true)
            .or_else(|| self.best(&fits))
            .map(|(route, found)| Self::reply(route, found, Reason::BestMatch))
            .ok_or(Unanswered::NoAnswer { route: first.route })
    }

    /// The routes with this method and path, those most alike first. HEAD
    /// is answered as GET when nothing is made for it.
    fn fits(&self, method: &str, path: &[String]) -> Vec<Fit> {
        let mut fits: Vec<Fit> = self
            .routes
            .iter()
            .enumerate()
            .filter(|(_, route)| route.method.eq_ignore_ascii_case(method))
            .filter_map(|(ix, route)| {
                let own = route.own.as_ref().and_then(|p| p.fit(path));
                let operation = route.operation.as_ref().and_then(|p| p.fit(path));
                Some(Fit {
                    route: ix,
                    alike: operation.or_else(|| own.clone())?,
                    own,
                })
            })
            .collect();
        if fits.is_empty() && method.eq_ignore_ascii_case("HEAD") {
            return self.fits("GET", path);
        }
        // Stable, so what is as alike stays in the collection's order.
        fits.sort_by(|a, b| (&b.alike, &b.own).cmp(&(&a.alike, &a.own)));
        fits
    }

    /// The example saved from this address, with the most of its query,
    /// then a successful one, then the first.
    fn same_address(
        &self,
        fits: &[Fit],
        path: &[String],
        query: &[(String, String)],
        wanted: impl Fn(&Example) -> bool,
    ) -> Option<(usize, Found<'_>)> {
        let mut best = None;
        for fit in fits {
            let route = &self.routes[fit.route];
            let bases = route.own.as_ref().map_or(&[][..], |own| &own.bases);
            for example in route.examples.iter().filter(|e| wanted(e)) {
                let Some(shared) = path::saved_from(&example.request, bases, path, query) else {
                    continue;
                };
                let score = (shared, is_success(example));
                if best.as_ref().is_none_or(|(most, _, _)| score > *most) {
                    best = Some((score, fit.route, Found::Example(example)));
                }
            }
        }
        best.map(|(_, route, found)| (route, found))
    }

    /// The best answer that isn't for this very address: of the routes as
    /// alike as the first, an example or else what is described, then of
    /// the next ones.
    fn best(&self, fits: &[Fit]) -> Option<(usize, Found<'_>)> {
        fits.chunk_by(|a, b| a.alike == b.alike).find_map(|group| {
            let example = group.iter().find_map(|fit| {
                let examples = &self.routes[fit.route].examples;
                let success = examples.iter().find(|e| is_success(e));
                // A request for another address of the operation, such as
                // "Order not found", has nothing to say about failures here.
                let any = success.or_else(|| fit.own.as_ref().and(examples.first()));
                Some((fit.route, Found::Example(any?)))
            });
            example.or_else(|| {
                group
                    .iter()
                    .find_map(|fit| Some((fit.route, self.routes[fit.route].documented()?)))
            })
        })
    }

    /// The answer the caller asks for, one saved from this address first.
    fn asked(
        &self,
        fits: &[Fit],
        asked: &Asked<'_>,
        path: &[String],
        query: &[(String, String)],
    ) -> Option<(usize, Found<'_>)> {
        let wanted = |name: &str, status: u16| {
            asked.code.is_none_or(|code| code == status)
                && asked.example.is_none_or(|e| e.eq_ignore_ascii_case(name))
        };
        self.same_address(fits, path, query, |e| wanted(&e.name, status_of(e)))
            .or_else(|| {
                fits.iter().find_map(|fit| {
                    let examples = &self.routes[fit.route].examples;
                    let found = examples.iter().find(|e| wanted(&e.name, status_of(e)))?;
                    Some((fit.route, Found::Example(found)))
                })
            })
            .or_else(|| {
                fits.iter().find_map(|fit| {
                    let route = &self.routes[fit.route];
                    let found = match (asked.code, asked.example) {
                        (Some(code), None) => route.described_as(code)?,
                        _ => route
                            .described
                            .iter()
                            .map(|d| Found::Described(d, d.status()))
                            .find(|found| match found {
                                Found::Described(d, status) => wanted(&d.name, *status),
                                Found::Example(_) => false,
                            })?,
                    };
                    Some((fit.route, found))
                })
            })
    }

    /// The route the caller may have meant.
    fn closest(&self, method: &str, path: &[String]) -> Option<usize> {
        self.routes
            .iter()
            .enumerate()
            .filter_map(|(ix, route)| {
                let distance = [&route.own, &route.operation]
                    .into_iter()
                    .flatten()
                    .filter_map(|pattern| pattern.distance(path))
                    .min()?;
                let other_method = !route.method.eq_ignore_ascii_case(method);
                Some(((distance, other_method), ix))
            })
            .min()
            .map(|(_, ix)| ix)
    }

    fn reply(route: usize, found: Found<'_>, reason: Reason) -> Answer {
        let (origin, status, response) = match found {
            Found::Example(example) => (
                Origin::Example(example.name.clone()),
                status_of(example),
                &example.response,
            ),
            Found::Described(described, status) => {
                (Origin::Specification, status, &described.response)
            }
        };
        let body = if matches!(status, 204 | 205 | 304) {
            Vec::new()
        } else {
            body_of(response)
        };
        Answer {
            route,
            origin,
            reason,
            status,
            headers: headers_of(response, !body.is_empty()),
            body,
        }
    }
}

impl Route {
    fn of_request(
        entry: &RequestEntry,
        examples: Vec<Example>,
        own: Option<Pattern>,
        operation: Option<(&Specification, Operation<'_>)>,
    ) -> Self {
        let request = &entry.request;
        let (described, operation) = operation.map_or((Vec::new(), None), |(of, operation)| {
            let pattern = Pattern::new(operation.path, bases_of(of));
            (described(of, &operation), Some(pattern))
        });
        Self {
            name: request.name.clone(),
            method: request.method.unwrap_or(Method::Get).as_str().to_owned(),
            path: operation
                .as_ref()
                .or(own.as_ref())
                .map_or_default(Pattern::text),
            request: Some(entry.path.clone()),
            examples,
            described,
            choice: None,
            own,
            operation,
        }
    }

    fn of_operation(specification: &Specification, operation: &Operation<'_>) -> Self {
        let pattern = Pattern::new(operation.path, bases_of(specification));
        Self {
            name: operation.title(),
            method: operation.method.to_owned(),
            path: pattern.text(),
            request: None,
            examples: Vec::new(),
            described: described(specification, operation),
            choice: None,
            own: None,
            operation: Some(pattern),
        }
    }

    /// The answer it always gives, when one was chosen.
    pub fn choice(&self) -> Option<&Choice> {
        self.choice.as_ref()
    }

    /// What tells it from the others from one time to the next: the file of
    /// its request, or else its method and path.
    pub fn key(&self) -> String {
        self.request.as_ref().map_or_else(
            || format!("{} {}", self.method, self.path),
            |file| {
                let parts = file.components().map(|c| c.as_os_str().to_string_lossy());
                parts.collect::<Vec<_>>().join("/")
            },
        )
    }

    /// What there is to choose from: its examples, then the statuses the API
    /// description has.
    pub fn offers(&self) -> Vec<Offer> {
        let examples = self.examples.iter().map(|example| Offer {
            choice: Choice::Example(example.name.clone()),
            status: status_of(example),
        });
        let described = self.described.iter().filter_map(|described| {
            let status = self.status_for(described)?;
            Some(Offer {
                choice: Choice::Status(status),
                status,
            })
        });
        examples.chain(described).collect()
    }

    /// A status that [`Self::described_as`] gives this response for. One for
    /// whatever isn't listed is an error, unless nothing else is.
    fn status_for(&self, described: &Described) -> Option<u16> {
        let own =
            (described.code != "default" || self.described.len() == 1).then(|| described.status());
        let range = described
            .code
            .chars()
            .next()
            .and_then(|first| first.to_digit(10))
            .and_then(|first| u16::try_from(first * 100).ok());
        let others = range.map_or(500..600, |first| first..first + 100);
        own.into_iter()
            .chain(others)
            .chain(400..500)
            .find(|status| match self.described_as(*status) {
                Some(Found::Described(found, _)) => std::ptr::eq(found, described),
                _ => false,
            })
    }

    /// Whether it has anything to answer with.
    pub fn has_answer(&self) -> bool {
        !self.examples.is_empty() || !self.described.is_empty()
    }

    /// Whether the API description says anything of a status, by itself, its
    /// range or as one of the rest.
    pub fn describes(&self, status: u16) -> bool {
        self.described_as(status).is_some()
    }

    fn chosen(&self, choice: &Choice) -> Option<Found<'_>> {
        match choice {
            Choice::Example(name) => self
                .examples
                .iter()
                .find(|e| e.name == *name)
                .map(Found::Example),
            Choice::Status(status) => self.described_as(*status),
        }
    }

    /// The first successful response described, then the one for whatever
    /// isn't listed, then the first.
    fn documented(&self) -> Option<Found<'_>> {
        let find = |wanted: fn(&Described) -> bool| self.described.iter().find(|d| wanted(d));
        find(|d| d.code.starts_with('2'))
            .or_else(|| find(|d| d.code == "default"))
            .or_else(|| self.described.first())
            .map(|d| Found::Described(d, d.status()))
    }

    /// What is described for a status: itself, its range or the rest.
    fn described_as(&self, status: u16) -> Option<Found<'_>> {
        let exact = status.to_string();
        let range = format!("{}XX", status / 100);
        [exact.as_str(), range.as_str(), "default"]
            .iter()
            .find_map(|code| {
                self.described
                    .iter()
                    .find(|d| d.code.eq_ignore_ascii_case(code))
            })
            .map(|d| Found::Described(d, status))
    }
}

impl Described {
    /// The status it is sent with when none is asked for.
    pub fn status(&self) -> u16 {
        sendable(self.response.status)
    }
}

/// What a `Prefer` header asks for: `code=404`, `example=Paid order`, or
/// both with a comma between them.
struct Asked<'a> {
    code: Option<u16>,
    example: Option<&'a str>,
}

impl<'a> Asked<'a> {
    fn read(header: &'a str) -> Option<Self> {
        let mut asked = Self {
            code: None,
            example: None,
        };
        for part in header.split([',', ';']) {
            let Some((name, value)) = part.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"');
            match name.trim().to_ascii_lowercase().as_str() {
                "code" => asked.code = value.parse().ok(),
                "example" if !value.is_empty() => asked.example = Some(value),
                _ => {}
            }
        }
        (asked.code.is_some() || asked.example.is_some()).then_some(asked)
    }

    fn text(&self) -> String {
        let code = self.code.map(|code| format!("code={code}"));
        let example = self.example.map(|name| format!("example={name}"));
        let parts: Vec<String> = code.into_iter().chain(example).collect();
        parts.join(", ")
    }
}

/// The paths a collection's requests go under, such as `/v1`, by what
/// their addresses start with in any of the environments.
struct Bases<'a> {
    collection: &'a Collection,
    /// By the start of an address and the folder it is in.
    known: HashMap<(String, PathBuf), Vec<String>>,
    /// The servers that variables lead to.
    variable: BTreeSet<String>,
    /// How many requests have a server written out.
    written: BTreeMap<String, usize>,
}

impl<'a> Bases<'a> {
    fn new(collection: &'a Collection) -> Self {
        Self {
            collection,
            known: HashMap::new(),
            variable: BTreeSet::new(),
            written: BTreeMap::new(),
        }
    }

    /// The address of a request, when it has one.
    fn pattern(&mut self, folders: &[&Folder], entry: &RequestEntry) -> Option<Pattern> {
        let (start, path) = path::parts(&entry.request.url)?;
        let bases = if start.contains("{{") {
            let dir = entry.path.parent().unwrap_or(Path::new("")).to_path_buf();
            let (collection, servers) = (self.collection, &mut self.variable);
            self.known
                .entry((start.to_owned(), dir))
                .or_insert_with(|| {
                    let addresses = Self::resolved(collection, folders, start);
                    servers.extend(addresses.iter().filter_map(|a| server_of(a)));
                    Self::paths(&addresses)
                })
                .clone()
        } else {
            if let Some(server) = server_of(start) {
                *self.written.entry(server).or_default() += 1;
            }
            Vec::new()
        };
        Some(Pattern::new(path, bases))
    }

    /// An address with each environment, and without one.
    fn resolved(collection: &Collection, folders: &[&Folder], start: &str) -> Vec<String> {
        // Secrets aren't looked up: a path has no use for them.
        let secrets = MemoryStore::new();
        let request = Request::default();
        let environments = collection.environments.iter().map(Some);
        environments
            .chain([None])
            .map(|environment| {
                Variables::for_request(collection, folders, &request, environment, &secrets)
                    .resolve(start)
                    .text
            })
            .collect()
    }

    /// The servers of the collection's own API: those of its variables, or
    /// else the one most requests have.
    fn servers(self) -> BTreeSet<String> {
        if !self.known.is_empty() {
            return self.variable;
        }
        let most = self.written.into_iter().max_by_key(|(_, count)| *count);
        most.map(|(server, _)| server).into_iter().collect()
    }

    /// The paths of `addresses`, each once.
    fn paths(addresses: &[String]) -> Vec<String> {
        let mut bases: Vec<String> = Vec::new();
        for address in addresses {
            let base = path::parts(address).map_or("", |(_, path)| path);
            let base = base.split(['?', '#']).next().unwrap_or_default();
            if !base.trim_matches('/').is_empty() && !bases.iter().any(|b| b == base) {
                bases.push(base.to_owned());
            }
        }
        bases
    }
}

/// The server of an address: `https://api.shop.example`.
fn server_of(address: &str) -> Option<String> {
    let url = Url::parse(address.trim()).ok()?;
    url.has_host().then(|| url.origin().ascii_serialization())
}

fn bases_of(specification: &Specification) -> Vec<String> {
    let mut bases = specification.base_paths();
    bases.retain(|base| !base.trim_matches('/').is_empty());
    bases
}

fn described(specification: &Specification, operation: &Operation<'_>) -> Vec<Described> {
    specification
        .answers(operation)
        .into_iter()
        .map(|(code, example)| Described {
            code,
            name: example.name,
            response: example.response,
        })
        .collect()
}

/// A status that can be sent as the only one of a request: those below 200
/// are followed by another.
fn sendable(status: Option<u16>) -> u16 {
    status.filter(|s| (200..1000).contains(s)).unwrap_or(200)
}

fn status_of(example: &Example) -> u16 {
    sendable(example.response.status)
}

fn is_success(example: &Example) -> bool {
    status_of(example) < 300
}

fn body_of(response: &ExampleResponse) -> Vec<u8> {
    if response.content == ContentKind::Binary {
        let text: String = response.body.split_whitespace().collect();
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(text) {
            return bytes;
        }
    }
    response.body.replace(MASK, HIDDEN).into_bytes()
}

/// The headers to send: those that can be, without what the server sets.
fn headers_of(response: &ExampleResponse, has_body: bool) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> = response
        .headers
        .iter()
        .filter(|h| h.enabled && !h.value.contains(MASK))
        .filter(|h| {
            let name = h.name.to_ascii_lowercase();
            !LEFT_OUT.contains(&name.as_str()) && !name.starts_with("access-control-")
        })
        .filter(|h| {
            http::HeaderName::from_bytes(h.name.as_bytes()).is_ok()
                && http::HeaderValue::from_str(&h.value).is_ok()
        })
        .map(|h| (h.name.clone(), h.value.clone()))
        .collect();
    let has_type = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    if has_body && !has_type {
        headers.insert(0, ("Content-Type".to_owned(), response.media().to_owned()));
    }
    headers
}

#[cfg(test)]
mod tests;
