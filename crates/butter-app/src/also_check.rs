//! How requests sent at once, together or by the runner, compare with the API
//! specs of other environments. Which ones is chosen once for all of them,
//! besides what each request is compared with already. Nothing is sent.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use butter_core::collection::Collection;
use butter_core::local::LocalSettings;
use butter_core::model::Request;
use butter_core::specification::{Elsewhere, Fit, Standing};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Div, Hsla, InteractiveElement as _, ParentElement as _, Styled as _, Task, div, px,
};

use crate::api_spec;
use crate::engine::{Outcome, Sent};
use crate::env_color;
use crate::response_panel::OtherEnvironment;
use crate::session::Session;
use crate::theme;
use crate::workspace::plural;

/// The room a row has for how it compares.
pub const MARK_WIDTH: f32 = 96.0;

/// A request to compare, or only to offer environments for.
pub struct Item {
    pub path: PathBuf,
    pub environment: Option<String>,
    /// The request as it was sent, and how that went.
    pub answered: Option<(Arc<Request>, Arc<Sent>)>,
}

/// What was found out about some requests.
pub struct Found {
    pub offered: Vec<OtherEnvironment>,
    /// How each compares now, where that can be told.
    pub compared: Vec<Option<Vec<Elsewhere>>>,
}

/// The environments offered to compare with, and what they were found for.
pub struct AlsoCheck {
    pub offered: Vec<OtherEnvironment>,
    known: Option<Known>,
    pub work: Task<()>,
}

/// What the answer depends on, besides the requests and the specs.
struct Known {
    collection: Arc<Collection>,
    environment: Option<String>,
    local: LocalSettings,
}

impl AlsoCheck {
    pub fn new() -> Self {
        Self {
            offered: Vec::new(),
            known: None,
            work: Task::ready(()),
        }
    }

    /// Has the next [`Self::is_due`] say yes: the requests or the specs
    /// changed.
    pub fn forget(&mut self) {
        self.known = None;
        self.work = Task::ready(());
    }

    /// Whether to look again: something it depends on changed since.
    pub fn is_due(&mut self, session: &Session) -> bool {
        let same = self.known.as_ref().is_some_and(|known| {
            Arc::ptr_eq(&known.collection, session.collection())
                && known.environment.as_deref() == session.environment()
                && known.local.checks_responses() == session.local().checks_responses()
                && known.local.also_checks_as(session.local())
        });
        if !same {
            self.known = Some(Known {
                collection: Arc::clone(session.collection()),
                environment: session.environment().map(str::to_owned),
                local: session.local().clone(),
            });
        }
        !same
    }
}

/// Finds out which environments `items` can be compared with, and how those
/// that were answered compare. For work off the UI thread: it reads specs.
pub fn look(
    collection: &Collection,
    local: &LocalSettings,
    several: bool,
    items: &[Item],
) -> Found {
    if !local.checks_responses() {
        return Found {
            offered: Vec::new(),
            compared: items
                .iter()
                .map(|item| item.answered.is_some().then(Vec::new))
                .collect(),
        };
    }
    let mut specs = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut standings: BTreeMap<String, Standing> = BTreeMap::new();
    let mut compared = Vec::with_capacity(items.len());
    for item in items {
        let others = specs
            .entry(item.environment.clone())
            .or_insert_with(|| api_spec::others(collection, item.environment.as_deref()));
        let Some(others) = others else {
            compared.push(item.answered.is_some().then(Vec::new));
            continue;
        };
        if seen.insert((&item.path, &item.environment)) {
            for (name, standing) in others.standing(&item.path) {
                let standing = match standings.remove(name) {
                    Some(known) => both(known, standing),
                    None => standing,
                };
                standings.insert(name.to_owned(), standing);
            }
        }
        let answered = item.answered.as_ref();
        compared.push(answered.and_then(|(request, sent)| {
            let Outcome::Response(exchange) = &sent.outcome else {
                return None;
            };
            // One that was renamed since keeps what was said of it.
            collection.find(&item.path)?;
            let wanted = |name: &str| local.is_also_checked(&item.path, name, several);
            Some(others.check_with(wanted, &item.path, request, exchange, &sent.secrets))
        }));
    }
    let chosen = |name: &str| {
        let mut chosen = local.several_also_check().iter();
        chosen.any(|one| one.eq_ignore_ascii_case(name))
    };
    let offered = collection.environments.iter().filter_map(|environment| {
        Some(OtherEnvironment {
            name: environment.name.clone(),
            color: env_color::of(environment),
            standing: standings.remove(&environment.name)?,
            chosen: chosen(&environment.name),
        })
    });
    Found {
        offered: offered.collect(),
        compared,
    }
}

/// How an environment stands for requests that follow different specs: it can
/// be compared with when it has any of them.
fn both(one: Standing, other: Standing) -> Standing {
    match (one, other) {
        (Standing::Here(a), Standing::Here(b)) => Standing::Here(if a == b { a } else { None }),
        (here @ Standing::Here(_), _) | (_, here @ Standing::Here(_)) => here,
        (why @ Standing::Unreadable(_), _) | (_, why @ Standing::Unreadable(_)) => why,
        _ => Standing::Missing,
    }
}

/// The colours of the collection's environments.
pub fn colors(collection: &Collection) -> Vec<(String, Hsla)> {
    let environments = collection.environments.iter();
    environments
        .filter_map(|e| Some((e.name.clone(), env_color::of(e)?)))
        .collect()
}

/// Each environment and how the request fits it, in words.
pub fn in_words(fits: &[Fit]) -> Vec<String> {
    let words = |fit: &Fit| {
        let how = match fit {
            Fit {
                differences: 0,
                unsure: true,
                ..
            } => "not fully compared".to_owned(),
            Fit { differences: 0, .. } => "matches".to_owned(),
            Fit { differences, .. } => plural(*differences, "difference", "differences"),
        };
        format!("{}: {how}", fit.environment)
    };
    fits.iter().map(words).collect()
}

/// What a row says of all its environments together.
pub fn mark_text(fits: &[Fit]) -> &'static str {
    if fits.is_empty() {
        ""
    } else if fits.iter().any(|fit| fit.unsure) {
        "–"
    } else {
        "✓"
    }
}

/// How a row compares: a tick, or how many differences there are.
pub fn mark(fits: &[Fit], cx: &App) -> Div {
    let colors = theme::colors(cx);
    let differences: usize = fits.iter().map(|fit| fit.differences).sum();
    let (text, color) = if differences > 0 {
        let text = plural(differences, "difference", "differences");
        (text, colors.status_client_error)
    } else {
        let text = mark_text(fits);
        let fits = text == "✓";
        let color = if fits {
            colors.status_success
        } else {
            colors.text_secondary
        };
        (text.to_owned(), color)
    };
    div()
        .w(px(MARK_WIDTH))
        .flex_none()
        .truncate()
        .text_size(px(12.0))
        .text_color(color)
        .child(text)
        .when(differences > 0, |d| {
            d.cursor_pointer()
                .debug_selector(|| "differences".to_owned())
        })
}

/// What the column of marks is called: the environment, when it is one.
pub fn column<'a>(rows: impl Iterator<Item = &'a Fit>) -> Option<String> {
    let names: BTreeSet<&str> = rows.map(|fit| fit.environment.as_str()).collect();
    match names.len() {
        0 => None,
        1 => names.first().map(|name| (*name).to_owned()),
        _ => Some("Others".to_owned()),
    }
}
