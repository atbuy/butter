//! The request to add to a collection for one that nothing answered.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{Bases, path};
use crate::collection::Collection;
use crate::model::{Auth, Method, Request};
use crate::url_params::query_from_url;

/// A request that isn't in the collection yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Missing {
    /// The folder for it, where the requests alike are.
    pub dir: PathBuf,
    /// Named by its path. Its address starts as those of the others do.
    pub request: Request,
}

impl Missing {
    /// The request `collection` lacks for `target`, a path and query that
    /// was asked for. `None` for a method requests can't have.
    pub fn of(collection: &Collection, method: &str, target: &str) -> Option<Self> {
        let method: Method = method.parse().ok()?;
        // As text: what comes from outside never names a variable.
        let target = target.replace("{{", "%7B%7B");
        let target = target.split('#').next().unwrap_or_default();
        let (asked, query) = target
            .split_once('?')
            .map_or((target, None), |(path, query)| (path, Some(query)));
        let asked = match asked.find("://") {
            Some(_) => path::parts(asked).map_or("", |(_, path)| path),
            None => asked,
        };
        let mut bases = Bases::new(collection);
        let mut starts: HashMap<_, usize> = HashMap::new();
        let mut most: Option<(usize, (&str, &str), String)> = None;
        let mut alike = None;
        for (folders, entry) in collection.requests() {
            let Some((start, own)) = path::parts(&entry.request.url) else {
                continue;
            };
            // `{{baseUrl}}orders` has its slash in the variable.
            let joined = own.is_empty() || own.starts_with(['/', '?', '#']);
            let start = (start, if joined { "/" } else { "" });
            let known = bases.pattern(&folders, entry).map(|p| p.bases);
            let rest = path::rest(&known.unwrap_or_default(), asked);
            let first = |path: &str| {
                path.split(['/', '?'])
                    .find(|s| !s.is_empty())
                    .map(str::to_owned)
            };
            if first(own).is_some() && first(own) == first(&rest) {
                let dir = entry.path.parent().unwrap_or(Path::new("")).to_path_buf();
                // Folders come first in the tree, so those in it do too.
                let depth = |dir: &Path| dir.components().count();
                if alike
                    .as_ref()
                    .is_none_or(|(other, ..): &(PathBuf, _, _)| depth(&dir) < depth(other))
                {
                    alike = Some((dir, start, rest));
                }
                continue;
            }
            let count = starts.entry(start).or_default();
            *count += 1;
            if most.as_ref().is_none_or(|(least, ..)| *count > *least) {
                most = Some((*count, start, rest));
            }
        }
        let (dir, (start, slash), rest) = alike
            .or_else(|| most.map(|(_, start, rest)| (PathBuf::new(), start, rest)))
            .unwrap_or_else(|| (PathBuf::new(), ("{{baseUrl}}", "/"), asked.to_owned()));
        let mut url = format!("{start}{slash}{}", rest.trim_start_matches('/'));
        if let Some(query) = query.filter(|query| !query.is_empty()) {
            url.push('?');
            url.push_str(query);
        }
        Some(Self {
            dir,
            request: Request {
                name: name_of(&rest).unwrap_or_else(|| method.as_str().to_owned()),
                method: Some(method),
                query: query_from_url(&[], &url),
                url,
                auth: Auth::Inherit,
                ..Request::default()
            },
        })
    }
}

/// `Order returns` for `/order-returns/12`.
fn name_of(path: &str) -> Option<String> {
    let words = path::segments(path)
        .into_iter()
        .next()?
        .replace(['-', '_'], " ");
    let mut letters = words.trim().chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}
