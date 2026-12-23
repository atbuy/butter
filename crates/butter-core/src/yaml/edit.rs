//! Changing a [`Document`] while rewriting as little of its text as possible.
//!
//! Every edit replaces one stretch of text and parses the result again, so
//! the tree always matches the text. A scalar that changes is rewritten where
//! it stands, keeping the comment after it; an entry or item that is added
//! or removed takes its own lines and nothing else. Only when a value changes
//! between a scalar and a collection, or a list or mapping is written in
//! brackets on one line, is that whole entry written again.

use std::fmt;
use std::ops::Range;

use super::node::{Kind, Node, Path, Seg, Slot};
use super::{Document, Newline, Value, parse, render};

/// Why an edit couldn't be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// The document uses YAML the editor doesn't cover; the reason says
    /// what and where.
    ReadOnly(String),
    /// The edit would have left text that doesn't read back. This is a bug
    /// in Butter; the document is left as it was.
    Broken(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::ReadOnly(reason) => write!(f, "the file can't be edited safely: {reason}"),
            EditError::Broken(reason) => write!(f, "the edit would have broken the file: {reason}"),
        }
    }
}

impl std::error::Error for EditError {}

type Result<T> = std::result::Result<T, EditError>;

/// A path step that owns its key, so a path can be built from values that
/// change while editing.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    Index(usize),
}

fn owned(path: &Path<'_>) -> Vec<Step> {
    path.0
        .iter()
        .map(|s| match s {
            Seg::Key(k) => Step::Key((*k).to_owned()),
            Seg::Index(i) => Step::Index(*i),
        })
        .collect()
}

fn with(path: &[Step], step: Step) -> Vec<Step> {
    let mut p = path.to_vec();
    p.push(step);
    p
}

/// A node found at a path, with what is needed to change it.
struct Found {
    node: Node,
    /// Its entry or item; `None` for the top of the document.
    slot: Option<Slot>,
    /// How many steps lead to the outermost bracketed collection holding
    /// it, when it is inside one (or is one).
    flow_root: Option<usize>,
}

/// Where to add an entry to a mapping.
enum At {
    Before(Slot),
    After(Slot),
}

impl Document {
    fn find(&self, path: &[Step]) -> Option<Found> {
        let mut node = &self.root;
        let mut slot = None;
        let mut flow_root = node.flow.then_some(0);
        for (depth, step) in path.iter().enumerate() {
            let (child, child_slot) = match (step, &node.kind) {
                (Step::Key(key), Kind::Map(entries)) => {
                    let e = entries.iter().find(|e| e.key == *key)?;
                    (&e.value, &e.slot)
                }
                (Step::Index(i), Kind::Seq(items)) => {
                    let item = items.get(*i)?;
                    (&item.value, &item.slot)
                }
                _ => return None,
            };
            node = child;
            slot = Some(child_slot.clone());
            if flow_root.is_none() && node.flow {
                flow_root = Some(depth + 1);
            }
        }
        Some(Found {
            node: node.clone(),
            slot,
            flow_root,
        })
    }

    fn check_editable(&self) -> Result<()> {
        match &self.read_only {
            Some(reason) => Err(EditError::ReadOnly(reason.clone())),
            None => Ok(()),
        }
    }

    /// Replaces `range` of the text with `with` and parses the result.
    fn splice(&mut self, range: Range<usize>, with: &str) -> Result<()> {
        let with = match self.newline {
            Newline::Lf => with.to_owned(),
            Newline::CrLf => with.replace('\n', "\r\n"),
        };
        let mut text = String::with_capacity(self.text.len() + with.len());
        text.push_str(&self.text[..range.start]);
        text.push_str(&with);
        text.push_str(&self.text[range.end..]);
        match parse::parse(&text) {
            Ok(root) => {
                self.text = text;
                self.root = root;
                Ok(())
            }
            Err(err) => Err(EditError::Broken(err.to_string())),
        }
    }

    /// Puts `value` at `path`, creating the mappings that lead to it. A
    /// value that is already there, read as text, changes nothing; a
    /// collection is brought in line entry by entry.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is read-only, or the path goes
    /// through a sequence position that doesn't exist.
    pub fn set<'p>(&mut self, path: impl Into<Path<'p>>, value: impl Into<Value>) -> Result<()> {
        self.check_editable()?;
        self.set_at(&owned(&path.into()), &value.into())
    }

    /// Removes what is at `path`. A mapping or sequence left empty goes too,
    /// so no empty sections stay behind. Returns whether anything was there.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is read-only.
    pub fn remove<'p>(&mut self, path: impl Into<Path<'p>>) -> Result<bool> {
        self.check_editable()?;
        self.remove_at(&owned(&path.into()))
    }

    /// Changes what is at `path` from `old` to `new`, touching only what
    /// differs between the two. Keys the file has but `old` doesn't, such as
    /// ones another program wrote, are kept, so `old` should be what
    /// Butter read from the file and `new` what it should hold now.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is read-only.
    pub fn update<'p>(
        &mut self,
        path: impl Into<Path<'p>>,
        old: &Value,
        new: &Value,
    ) -> Result<()> {
        self.check_editable()?;
        self.update_at(&owned(&path.into()), old, new)
    }

    /// Inserts `value` into the sequence at `path`, at `index` (at the end
    /// when past it). A missing sequence is created.
    ///
    /// # Errors
    ///
    /// Returns an error when the document is read-only.
    pub fn insert<'p>(
        &mut self,
        path: impl Into<Path<'p>>,
        index: usize,
        value: impl Into<Value>,
    ) -> Result<()> {
        self.check_editable()?;
        self.insert_item(&owned(&path.into()), index, &value.into())
    }

    fn set_at(&mut self, path: &[Step], value: &Value) -> Result<()> {
        let Some(found) = self.find(path) else {
            return self.add(path, value);
        };
        if found.node.holds(value) {
            return Ok(());
        }
        if let Some(depth) = found.flow_root {
            return self.change_flow(path, depth, Some(value));
        }
        match (&found.node.kind, value) {
            (Kind::Scalar { .. }, v) if v.is_scalar() => {
                let indent = found.slot.as_ref().map_or(0, |s| s.indent) + 2;
                let mut text = render::scalar(v, indent);
                if found.node.span.is_empty() && found.slot.is_some() {
                    text.insert(0, ' ');
                }
                self.splice(found.node.span.clone(), &text)
            }
            (Kind::Map(_), Value::Map(entries)) if !entries.is_empty() => {
                let current = found.node.to_value();
                self.update_at(path, &current, value)
            }
            (Kind::Seq(_), Value::Seq(items)) if !items.is_empty() => {
                let current = found.node.to_value();
                self.update_at(path, &current, value)
            }
            _ => self.replace(path, &found, value),
        }
    }

    /// Adds a value at a path that has nothing yet.
    fn add(&mut self, path: &[Step], value: &Value) -> Result<()> {
        let Some((last, parent)) = path.split_last() else {
            return self.replace(
                path,
                &self.find(path).expect("the top always exists"),
                value,
            );
        };
        match (last, self.find(parent)) {
            (Step::Key(key), Some(p)) if p.node.is_map() => {
                if p.flow_root.is_some() {
                    return self.change_flow(path, p.flow_root.unwrap_or(0), Some(value));
                }
                let Kind::Map(entries) = &p.node.kind else {
                    unreachable!()
                };
                let at = At::After(
                    entries
                        .last()
                        .expect("a block mapping has entries")
                        .slot
                        .clone(),
                );
                self.insert_entry(parent, key, value, at)
            }
            (Step::Key(key), Some(_) | None) => {
                let wrapped = Value::Map(vec![(key.clone(), value.clone())]);
                self.set_at(parent, &wrapped)
            }
            (Step::Index(i), Some(p)) if p.node.is_seq() => self.insert_item(parent, *i, value),
            (Step::Index(_), _) => self.set_at(parent, &Value::Seq(vec![value.clone()])),
        }
    }

    /// Writes the whole entry or item at `path` again, holding `value`.
    fn replace(&mut self, path: &[Step], found: &Found, value: &Value) -> Result<()> {
        let Some(slot) = &found.slot else {
            // The top of the document. Comments around it stay.
            let mut text = render::document(value, self.spaced_keys);
            let span = found.node.span.clone();
            if span.is_empty() {
                // Nothing but comments, or nothing at all: add after them.
                let end = self.text.len();
                if end > 0 && !self.text.ends_with('\n') {
                    text.insert(0, '\n');
                }
                return self.splice(end..end, &text);
            }
            // The span stops before the last line's break, which stays.
            if span.end < self.text.len() {
                text.pop();
            }
            return self.splice(span, &text);
        };
        let parent = self
            .find(&path[..path.len() - 1])
            .expect("the parent exists");
        let mut text = match (&parent.node.kind, path.last()) {
            (Kind::Map(_), Some(Step::Key(key))) => render::entry(key, value, slot.indent),
            _ => render::item(value, slot.indent),
        };
        if slot.mid_line {
            text.drain(..slot.indent);
        }
        if slot.end == self.text.len() && !self.text.ends_with('\n') {
            text.pop();
        }
        self.splice(slot.start..slot.end, &text)
    }

    /// Changes something inside a bracketed collection by writing that
    /// collection again, on one line. `depth` steps of `path` lead to it.
    /// `None` removes what is at `path`.
    fn change_flow(&mut self, path: &[Step], depth: usize, value: Option<&Value>) -> Result<()> {
        let outer = &path[..depth];
        let found = self.find(outer).expect("the collection exists");
        let mut whole = found.node.to_value();
        edit_value(&mut whole, &path[depth..], value);
        if depth == 0 || found.node.span.is_empty() {
            return self.replace(outer, &found, &whole);
        }
        let text = render::flow(&whole);
        self.splice(found.node.span.clone(), &text)
    }

    fn insert_entry(&mut self, parent: &[Step], key: &str, value: &Value, at: At) -> Result<()> {
        let at_top = parent.is_empty();
        let (anchor, before) = match at {
            At::Before(slot) => (slot, true),
            At::After(slot) => (slot, false),
        };
        if before && anchor.mid_line {
            // The first key after `- `: write the item again.
            let found = self.find(parent).expect("the mapping exists");
            let mut whole = found.node.to_value();
            if let Value::Map(entries) = &mut whole {
                entries.insert(0, (key.to_owned(), value.clone()));
            }
            return self.replace(parent, &found, &whole);
        }
        let mut text = render::entry(key, value, anchor.indent);
        let spaced = |k: &str| at_top && self.spaced_keys.contains(&k);
        let pos = if before { anchor.start } else { anchor.end };
        if spaced(key) && pos > 0 && !self.preceded_by_blank(pos) {
            text.insert(0, '\n');
        }
        if before {
            let next_key = self.key_at_slot(parent, &anchor);
            if next_key.as_deref().is_some_and(spaced) {
                text.push('\n');
            }
        }
        if pos == self.text.len() && !self.text.is_empty() && !self.text.ends_with('\n') {
            text.insert(0, '\n');
            text.pop();
        }
        self.splice(pos..pos, &text)
    }

    /// The key of the entry in `slot` of the mapping at `parent`.
    fn key_at_slot(&self, parent: &[Step], slot: &Slot) -> Option<String> {
        let found = self.find(parent)?;
        match &found.node.kind {
            Kind::Map(entries) => entries
                .iter()
                .find(|e| e.slot == *slot)
                .map(|e| e.key.clone()),
            _ => None,
        }
    }

    /// Whether the line before `pos` is blank.
    fn preceded_by_blank(&self, pos: usize) -> bool {
        let before = self.text[..pos].trim_end_matches(['\n', '\r']);
        let gap = &self.text[before.len()..pos];
        gap.matches('\n').count() >= 2
    }

    fn insert_item(&mut self, path: &[Step], index: usize, value: &Value) -> Result<()> {
        let Some(found) = self.find(path) else {
            return self.set_at(path, &Value::Seq(vec![value.clone()]));
        };
        if let Some(depth) = found.flow_root {
            let mut whole = found.node.to_value();
            if let Value::Seq(items) = &mut whole {
                items.insert(index.min(items.len()), value.clone());
            }
            return self.change_flow(path, depth, Some(&whole));
        }
        let Kind::Seq(items) = &found.node.kind else {
            let mut whole = vec![value.clone()];
            if !found.node.is_null() {
                whole.insert(0, found.node.to_value());
            }
            return self.set_at(path, &Value::Seq(whole));
        };
        let indent = items[0].slot.indent;
        let mut text = render::item(value, indent);
        if let Some(next) = items.get(index) {
            if next.slot.mid_line {
                let mut whole = found.node.to_value();
                if let Value::Seq(values) = &mut whole {
                    values.insert(index, value.clone());
                }
                return self.replace(path, &found, &whole);
            }
            return self.splice(next.slot.start..next.slot.start, &text);
        }
        let end = items.last().expect("not empty").slot.end;
        if end == self.text.len() && !self.text.ends_with('\n') {
            text.insert(0, '\n');
            text.pop();
        }
        self.splice(end..end, &text)
    }

    fn remove_at(&mut self, path: &[Step]) -> Result<bool> {
        let Some(found) = self.find(path) else {
            return Ok(false);
        };
        let Some((_, parent_path)) = path.split_last() else {
            self.splice(0..self.text.len(), "")?;
            return Ok(true);
        };
        if let Some(depth) = found.flow_root
            && depth < path.len()
        {
            self.change_flow(path, depth, None)?;
            return Ok(true);
        }
        let parent = self.find(parent_path).expect("the parent exists");
        let siblings = match &parent.node.kind {
            Kind::Map(entries) => entries.len(),
            Kind::Seq(items) => items.len(),
            Kind::Scalar { .. } => 0,
        };
        if siblings == 1 && !parent_path.is_empty() {
            return self.remove_at(parent_path);
        }
        let slot = found.slot.expect("not the top");
        if slot.mid_line && siblings > 1 {
            let mut whole = parent.node.to_value();
            edit_value(&mut whole, &path[path.len() - 1..], None);
            self.replace(parent_path, &parent, &whole)?;
            return Ok(true);
        }
        let mut range = slot.start..slot.end;
        // Don't leave two blank runs meeting where the entry was.
        let after_blank = range.end >= self.text.len()
            || self.text[range.end..].starts_with('\n')
            || self.text[range.end..].starts_with("\r\n");
        if after_blank {
            let before = self.text[..range.start].trim_end_matches([' ', '\n', '\r']);
            let start = before.len()
                + self.text[before.len()..range.start]
                    .find('\n')
                    .map_or(0, |i| i + 1);
            if start < range.start {
                range.start = start;
            }
        }
        if range.end >= self.text.len() && range.start > 0 && !self.text.ends_with('\n') {
            // Keep the file's lack of a final line break.
            let trimmed = self.text[..range.start]
                .trim_end_matches(['\n', '\r'])
                .len();
            range.start = trimmed;
        }
        self.splice(range, "")?;
        Ok(true)
    }

    fn update_at(&mut self, path: &[Step], old: &Value, new: &Value) -> Result<()> {
        if old == new {
            return Ok(());
        }
        let Some(found) = self.find(path) else {
            return self.set_at(path, new);
        };
        if found.flow_root.is_some() {
            return self.set_at_direct(path, &found, new);
        }
        match (&found.node.kind, old, new) {
            (Kind::Map(_), Value::Map(old_entries), Value::Map(new_entries))
                if !new_entries.is_empty() =>
            {
                // Add and change first, so the mapping is never left empty
                // (and pruned) on the way.
                for (idx, (key, new_value)) in new_entries.iter().enumerate() {
                    let child = with(path, Step::Key(key.clone()));
                    let old_value = old_entries.iter().find(|(k, _)| k == key).map(|(_, v)| v);
                    match (self.find(&child), old_value) {
                        (Some(_), Some(old_value)) => {
                            self.update_at(&child, old_value, new_value)?;
                        }
                        (Some(current), None) => {
                            let current = current.node.to_value();
                            self.update_at(&child, &current, new_value)?;
                        }
                        // A default Butter filled in, unchanged: the file
                        // never had it and doesn't need it now.
                        (None, Some(old_value)) if old_value == new_value => {}
                        (None, _) => {
                            self.insert_in_order(path, key, new_value, new_entries, idx)?;
                        }
                    }
                }
                for (key, old_value) in old_entries {
                    if !new_entries.iter().any(|(k, _)| k == key) {
                        self.remove_known(&with(path, Step::Key(key.clone())), old_value)?;
                    }
                }
                Ok(())
            }
            (Kind::Seq(items), Value::Seq(old_items), Value::Seq(new_items))
                if !new_items.is_empty() =>
            {
                // Items are matched by position, so `old` is only trusted when
                // each item of the file still has what `old` says it has.
                let old_items = if items.len() == old_items.len()
                    && items.iter().zip(old_items).all(|(i, o)| i.value.covers(o))
                {
                    old_items.clone()
                } else {
                    items.iter().map(|i| i.value.to_value()).collect()
                };
                let prefix = old_items
                    .iter()
                    .zip(new_items)
                    .take_while(|(a, b)| a == b)
                    .count();
                let max_suffix = old_items.len().min(new_items.len()) - prefix;
                let suffix = old_items
                    .iter()
                    .rev()
                    .zip(new_items.iter().rev())
                    .take(max_suffix)
                    .take_while(|(a, b)| a == b)
                    .count();
                let old_mid = &old_items[prefix..old_items.len() - suffix];
                let new_mid = &new_items[prefix..new_items.len() - suffix];
                if old_mid.len() == new_mid.len() {
                    for (j, (o, n)) in old_mid.iter().zip(new_mid).enumerate() {
                        self.update_at(&with(path, Step::Index(prefix + j)), o, n)?;
                    }
                    return Ok(());
                }
                // Change the items both have in place, then add or remove
                // the rest at the end of the changed stretch.
                let common = old_mid.len().min(new_mid.len());
                for j in 0..common {
                    self.update_at(
                        &with(path, Step::Index(prefix + j)),
                        &old_mid[j],
                        &new_mid[j],
                    )?;
                }
                if new_mid.len() > common {
                    for (j, n) in new_mid[common..].iter().enumerate() {
                        self.insert_item(path, prefix + common + j, n)?;
                    }
                } else {
                    for j in (common..old_mid.len()).rev() {
                        self.remove_at(&with(path, Step::Index(prefix + j)))?;
                    }
                }
                Ok(())
            }
            _ => self.set_at_direct(path, &found, new),
        }
    }

    /// [`Document::set_at`] for a node already found, without comparing
    /// collections again.
    fn set_at_direct(&mut self, path: &[Step], found: &Found, value: &Value) -> Result<()> {
        if found.node.holds(value) {
            return Ok(());
        }
        if let Some(depth) = found.flow_root {
            return self.change_flow(path, depth, Some(value));
        }
        if matches!(found.node.kind, Kind::Scalar { .. }) && value.is_scalar() {
            return self.set_at(path, value);
        }
        if (found.node.is_map() && matches!(value, Value::Map(e) if !e.is_empty()))
            || (found.node.is_seq() && matches!(value, Value::Seq(i) if !i.is_empty()))
        {
            let current = found.node.to_value();
            return self.update_at(path, &current, value);
        }
        self.replace(path, found, value)
    }

    /// Removes the parts of what is at `path` that `old` has, keeping
    /// anything else a mapping holds; the mapping goes if nothing is left.
    fn remove_known(&mut self, path: &[Step], old: &Value) -> Result<()> {
        let Some(found) = self.find(path) else {
            return Ok(());
        };
        if let (Kind::Map(_), Value::Map(old_entries)) = (&found.node.kind, old)
            && found.flow_root.is_none()
        {
            let extra = found
                .node
                .entries()
                .any(|(k, _)| !old_entries.iter().any(|(ok, _)| ok == k));
            if extra {
                for (key, old_value) in old_entries {
                    self.remove_known(&with(path, Step::Key(key.clone())), old_value)?;
                }
                return Ok(());
            }
        }
        self.remove_at(path).map(|_| ())
    }

    /// Adds `key` to the mapping at `path` where it falls in `order`: after
    /// the nearest key before it there that the mapping has, else before the
    /// nearest one after it.
    fn insert_in_order(
        &mut self,
        path: &[Step],
        key: &str,
        value: &Value,
        order: &[(String, Value)],
        idx: usize,
    ) -> Result<()> {
        let Some(found) = self.find(path) else {
            return self.set_at(&with(path, Step::Key(key.to_owned())), value);
        };
        let Kind::Map(entries) = &found.node.kind else {
            return self.set_at(&with(path, Step::Key(key.to_owned())), value);
        };
        if found.flow_root.is_some() {
            let depth = found.flow_root.unwrap_or(0);
            return self.change_flow(&with(path, Step::Key(key.to_owned())), depth, Some(value));
        }
        let slot_of = |k: &str| entries.iter().find(|e| e.key == k).map(|e| e.slot.clone());
        let at = order[..idx]
            .iter()
            .rev()
            .find_map(|(k, _)| slot_of(k).map(At::After))
            .or_else(|| {
                order[idx + 1..]
                    .iter()
                    .find_map(|(k, _)| slot_of(k).map(At::Before))
            })
            .unwrap_or_else(|| At::After(entries.last().expect("not empty").slot.clone()));
        self.insert_entry(path, key, value, at)
    }
}

/// Changes an owned value at `path`: sets it, or removes it for `None`.
fn edit_value(value: &mut Value, path: &[Step], new: Option<&Value>) {
    let Some((first, rest)) = path.split_first() else {
        if let Some(new) = new {
            *value = new.clone();
        }
        return;
    };
    match (first, value) {
        (Step::Key(key), Value::Map(entries)) => {
            let pos = entries.iter().position(|(k, _)| k == key);
            match (pos, new, rest.is_empty()) {
                (Some(p), None, true) => {
                    entries.remove(p);
                }
                (Some(p), _, _) => edit_value(&mut entries[p].1, rest, new),
                (None, Some(new), _) => {
                    let mut child = Value::Null;
                    edit_value(&mut child, rest, Some(new));
                    entries.push((key.clone(), child));
                }
                (None, None, _) => {}
            }
        }
        (Step::Index(i), Value::Seq(items)) => match (new, rest.is_empty()) {
            (None, true) if *i < items.len() => {
                items.remove(*i);
            }
            (_, _) if *i < items.len() => edit_value(&mut items[*i], rest, new),
            (Some(new), _) => {
                let mut child = Value::Null;
                edit_value(&mut child, rest, Some(new));
                items.push(child);
            }
            (None, _) => {}
        },
        (step, value) => {
            if let Some(new) = new {
                *value = match step {
                    Step::Key(key) => Value::Map(vec![(key.clone(), Value::Null)]),
                    Step::Index(_) => Value::Seq(vec![Value::Null]),
                };
                edit_value(value, path, Some(new));
            }
        }
    }
}
