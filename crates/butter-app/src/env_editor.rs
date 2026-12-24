//! The Environments dialog: every environment of the collection, its
//! variables, and a side-by-side comparison.
//!
//! Variables are edited in memory and written when saved, each file through
//! [`EnvironmentFile`] so only changed lines move, and secret values into the
//! machine's secret store. Making, renaming, copying and deleting an
//! environment happen at once, as they do in the sidebar, and take the
//! environment's secret values along. So does choosing its colour.

use std::collections::BTreeSet;
use std::sync::Arc;

use butter_core::collection::{Collection, EnvironmentFile};
use butter_core::model::{Environment, KeyValue, Variable};
use butter_core::secrets::{self, SecretStore};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{ButtonVariant, ButtonVariants as _};
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::actions::{self, CloseDialog, Quit, SaveRequest};
use crate::env_color::{self, ColorPicked, ColorPicker};
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::session::Session;
use crate::theme;
use crate::ui::{self, Inactive as _};

const NAV_WIDTH: f32 = 220.0;
const MAX_HEIGHT: f32 = 640.0;
const WIDTH: f32 = 960.0;

/// One environment: as saved, and as edited.
#[derive(Clone)]
struct Draft {
    /// As on disk, with secret values from the store.
    saved: Environment,
    edited: Environment,
}

impl Draft {
    fn new(environment: Environment) -> Self {
        Self {
            saved: environment.clone(),
            edited: environment,
        }
    }

    fn name(&self) -> &str {
        &self.edited.name
    }

    fn is_dirty(&self) -> bool {
        self.saved.variables != self.edited.variables
    }

    fn secret_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .saved
            .variables
            .iter()
            .chain(&self.edited.variables)
            .filter(|v| v.secret)
            .map(|v| v.name.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

/// What the right side shows.
#[derive(Clone, PartialEq, Eq)]
enum Shown {
    Environment(String),
    Compare,
}

/// A name being typed: a new environment's, or a new name for one.
struct NameField {
    /// The environment being renamed; `None` for a new one.
    renaming: Option<String>,
    input: Entity<InputState>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

pub enum EnvEditorEvent {
    /// The dialog is done and can close.
    Close,
    /// The dialog is done, and Butter was asked to quit.
    Quit,
}

pub struct EnvEditor {
    session: Entity<Session>,
    collection: Arc<Collection>,
    /// Where secret values are kept; opened off the UI thread.
    store: Option<Arc<dyn SecretStore>>,
    drafts: Vec<Draft>,
    /// Still reading the environments and their secrets.
    loading: bool,
    shown: Option<Shown>,
    table: Entity<KvTable>,
    name_field: Option<NameField>,
    picker: Entity<ColorPicker>,
    picker_open: bool,
    /// Environments whose colour was changed here and isn't in their file
    /// yet, because it is still being dragged or a save is under way.
    recolored: BTreeSet<String>,
    /// A problem to show in the footer, such as a failed save.
    error: Option<SharedString>,
    saving: bool,
    /// Counts loads, so an older one finishing late is ignored.
    generation: u64,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<EnvEditorEvent> for EnvEditor {}

impl EnvEditor {
    /// The editor for the session's collection, showing `selected` (or the
    /// chosen environment, or the first). `store` is for tests; normally the
    /// machine's store is opened.
    pub fn new(
        session: Entity<Session>,
        selected: Option<String>,
        store: Option<Arc<dyn SecretStore>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let collection = Arc::clone(session.read(cx).collection());
        let selected = selected.or_else(|| session.read(cx).environment().map(str::to_owned));
        let table = cx.new(|cx| {
            KvTable::new(
                "env-vars",
                Options::new(Shape::Free, ["Name", "Value"]).secrets(),
                &[],
                window,
                cx,
            )
        });
        let picker = cx.new(|cx| ColorPicker::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&picker, |this, _, picked: &ColorPicked, cx| {
                this.pick_color(picked, cx);
            }),
            cx.subscribe_in(
                &table,
                window,
                |this, table, KvTableEvent::Changed, _, cx| {
                    let (pairs, flags) = {
                        let table = table.read(cx);
                        (table.pairs().to_vec(), table.secret_flags().to_vec())
                    };
                    this.table_edited(&pairs, &flags, cx);
                },
            ),
        ];
        let mut this = Self {
            session,
            collection,
            store,
            drafts: Vec::new(),
            loading: true,
            shown: selected.map(Shown::Environment),
            table,
            name_field: None,
            picker,
            picker_open: false,
            recolored: BTreeSet::new(),
            error: None,
            saving: false,
            generation: 0,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.load(window, cx);
        this
    }

    /// Whether any environment has unsaved edits.
    pub fn is_dirty(&self) -> bool {
        self.drafts.iter().any(Draft::is_dirty)
    }

    #[cfg(test)]
    pub fn table(&self) -> Entity<KvTable> {
        self.table.clone()
    }

    #[cfg(test)]
    pub fn names(&self) -> Vec<String> {
        self.drafts.iter().map(|d| d.name().to_owned()).collect()
    }

    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    #[cfg(test)]
    pub fn name_input(&self) -> Option<Entity<InputState>> {
        self.name_field.as_ref().map(|f| f.input.clone())
    }

    #[cfg(test)]
    pub fn name_error(&self) -> Option<SharedString> {
        self.name_field.as_ref().and_then(|f| f.error.clone())
    }

    // ----- Loading -----

    /// Reads every environment's secret values, off the UI thread, and
    /// shows them. Unsaved edits survive: an edited environment keeps its
    /// edits and only learns what is now on disk.
    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let collection = Arc::clone(&self.collection);
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (store, loaded) = cx
                .background_spawn(async move {
                    let store: Arc<dyn SecretStore> =
                        store.unwrap_or_else(|| Arc::from(secrets::open(&collection.root)));
                    let mut problems = Vec::new();
                    let loaded: Vec<Environment> = collection
                        .environments
                        .iter()
                        .map(|env| {
                            let (env, unreadable) = secrets::with_values(env, store.as_ref());
                            for u in unreadable {
                                problems.push(format!(
                                    "Couldn't read {} in {}: {}",
                                    u.name, env.name, u.error
                                ));
                            }
                            env
                        })
                        .collect();
                    (store, (loaded, problems))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.generation == generation {
                    this.store = Some(store);
                    this.loaded(loaded.0, loaded.1, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn loaded(
        &mut self,
        loaded: Vec<Environment>,
        problems: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut drafts: Vec<Draft> = loaded
            .into_iter()
            .map(|mut env| {
                // A colour chosen here a moment ago is newer than the file's.
                if self.recolored.contains(&env.name)
                    && let Some(ix) = self.position(&env.name)
                {
                    env.color.clone_from(&self.drafts[ix].edited.color);
                }
                if let Some(old) = self
                    .drafts
                    .iter()
                    .find(|d| d.name() == env.name && d.is_dirty())
                {
                    // The colour is never a draft, so the file's is taken.
                    let edited = Environment {
                        color: env.color.clone(),
                        ..old.edited.clone()
                    };
                    Draft { saved: env, edited }
                } else {
                    {
                        // Files list secrets after the plain variables; keep
                        // the order shown so a save doesn't move rows.
                        if let Some(old) = self.drafts.iter().find(|d| d.name() == env.name) {
                            let order = |v: &Variable| {
                                old.edited
                                    .variables
                                    .iter()
                                    .position(|o| o.name == v.name)
                                    .unwrap_or(usize::MAX)
                            };
                            env.variables.sort_by_key(order);
                        }
                        Draft::new(env)
                    }
                }
            })
            .collect();
        // Made here a moment ago, after the collection was last read: keep
        // it while its file is there.
        for draft in &self.drafts {
            let known = drafts.iter().any(|d| d.name() == draft.name());
            let on_disk = self
                .collection
                .root
                .join(self.collection.environment_file(draft.name()))
                .is_file();
            if !known && on_disk {
                drafts.push(draft.clone());
            }
        }
        self.drafts = drafts;
        self.loading = false;
        if let Some(problem) = problems.into_iter().next() {
            self.error = Some(problem.into());
        }
        let keep = match &self.shown {
            Some(Shown::Environment(name)) => self.position(name).is_some(),
            Some(Shown::Compare) => self.drafts.len() > 1,
            None => false,
        };
        if !keep {
            self.shown = self
                .drafts
                .first()
                .map(|d| Shown::Environment(d.name().to_owned()));
        }
        self.show_table(window, cx);
        cx.notify();
    }

    /// The collection was read again, after a change on disk or one made
    /// here.
    pub fn set_collection(
        &mut self,
        collection: Arc<Collection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.collection = collection;
        self.load(window, cx);
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.drafts.iter().position(|d| d.name() == name)
    }

    fn shown_draft(&self) -> Option<&Draft> {
        match &self.shown {
            Some(Shown::Environment(name)) => self.position(name).map(|ix| &self.drafts[ix]),
            _ => None,
        }
    }

    /// Puts the shown environment's variables in the table.
    fn show_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (pairs, flags) = match self.shown_draft() {
            Some(draft) => rows(&draft.edited),
            None => (Vec::new(), Vec::new()),
        };
        self.table
            .update(cx, |table, cx| table.set_rows(&pairs, &flags, window, cx));
    }

    fn show(&mut self, shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        if self.shown.as_ref() != Some(&shown) {
            self.shown = Some(shown);
            self.picker_open = false;
            self.show_table(window, cx);
            cx.notify();
        }
    }

    // ----- Colours -----

    pub fn set_picker_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open {
            let color = self.shown_draft().and_then(|d| d.edited.color.clone());
            self.picker.update(cx, |picker, cx| {
                picker.show(color.as_deref(), window, cx);
            });
            window.focus(&self.picker.focus_handle(cx), cx);
        } else if self.picker_open {
            window.focus(&self.focus, cx);
        }
        self.picker_open = open;
        cx.notify();
    }

    /// Shows the picked colour, and writes it once it is settled on.
    fn pick_color(&mut self, picked: &ColorPicked, cx: &mut Context<Self>) {
        let Some(Shown::Environment(name)) = &self.shown else {
            return;
        };
        let Some(ix) = self.position(name) else {
            return;
        };
        self.recolored.insert(name.clone());
        let draft = &mut self.drafts[ix];
        draft.saved.color.clone_from(&picked.color);
        draft.edited.color.clone_from(&picked.color);
        if picked.done {
            self.write_colors(cx);
        }
        cx.notify();
    }

    /// Writes the colours changed here to their files. Waits for a save under
    /// way, which writes the same files.
    fn write_colors(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        for name in std::mem::take(&mut self.recolored) {
            let Some(ix) = self.position(&name) else {
                continue;
            };
            let color = self.drafts[ix].edited.color.clone();
            if let Err(err) = self
                .collection
                .set_environment_color(&name, color.as_deref())
            {
                // What the file still has.
                let old = self
                    .collection
                    .environment(&name)
                    .and_then(|e| e.color.clone());
                self.drafts[ix].saved.color.clone_from(&old);
                self.drafts[ix].edited.color = old;
                self.error = Some(format!("Couldn't save the colour of {name}: {err}").into());
            }
        }
        cx.notify();
    }

    fn table_edited(&mut self, pairs: &[KeyValue], flags: &[bool], cx: &mut Context<Self>) {
        let Some(Shown::Environment(name)) = &self.shown else {
            return;
        };
        let Some(ix) = self.position(name) else {
            return;
        };
        self.drafts[ix].edited.variables = pairs
            .iter()
            .zip(flags.iter().copied().chain(std::iter::repeat(false)))
            .map(|(pair, secret)| Variable {
                name: pair.name.clone(),
                value: pair.value.clone(),
                enabled: pair.enabled,
                secret,
            })
            .collect();
        cx.notify();
    }

    // ----- Saving and closing -----

    /// Writes every edited environment and its secret values, off the UI
    /// thread. `then` runs with whether everything was saved.
    pub fn save(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(bool, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.saving {
            return;
        }
        let dirty: Vec<Draft> = self
            .drafts
            .iter()
            .filter(|d| d.is_dirty())
            .cloned()
            .collect();
        let Some(store) = self.store.clone() else {
            return;
        };
        if dirty.is_empty() {
            then(true, window, cx);
            return;
        }
        self.saving = true;
        self.error = None;
        cx.notify();
        let collection = Arc::clone(&self.collection);
        cx.spawn_in(window, async move |this, cx| {
            let results = cx
                .background_spawn(async move {
                    dirty
                        .into_iter()
                        .map(|draft| {
                            let path = collection
                                .root
                                .join(collection.environment_file(draft.name()));
                            let result = save_one(&path, &draft, store.as_ref());
                            (draft, result)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                this.write_colors(cx);
                let mut ok = true;
                for (draft, result) in results {
                    match result {
                        Ok(()) => {
                            // What scripts set in it without saving gives
                            // way to what was saved here.
                            this.session
                                .update(cx, |s, _| s.forget_environment_values(draft.name()));
                            if let Some(ix) = this.position(draft.name()) {
                                this.drafts[ix].saved = draft.edited;
                            }
                        }
                        Err(err) => {
                            ok = false;
                            this.error =
                                Some(format!("Couldn't save {}: {err}", draft.name()).into());
                        }
                    }
                }
                cx.notify();
                then(ok, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Closes the dialog, first asking about unsaved edits. A name being
    /// typed, or the colour picker, is put away first.
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker_open {
            self.set_picker_open(false, window, cx);
            return;
        }
        if self.name_field.is_some() {
            self.cancel_name(window, cx);
            return;
        }
        self.close(false, window, cx);
    }

    /// Ends the dialog, asking about unsaved edits first; `quit` when
    /// Butter is to quit afterwards.
    fn close(&mut self, quit: bool, window: &mut Window, cx: &mut Context<Self>) {
        let done = move |cx: &mut Context<Self>| {
            cx.emit(if quit {
                EnvEditorEvent::Quit
            } else {
                EnvEditorEvent::Close
            });
        };
        if !self.is_dirty() {
            done(cx);
            return;
        }
        let this = cx.entity().downgrade();
        ui::open_dialog(window, cx, move |dialog, _, cx| {
            let (save, discard) = (this.clone(), this.clone());
            dialog
                .title("Save the changes to your environments?")
                .w(ui::dialog::CONFIRM)
                .child("Your edits will be lost if you don't save them.")
                .footer(
                    ui::dialog::footer(cx)
                        .child(
                            ui::button("cancel")
                                .debug_selector(|| "env-prompt-cancel".to_owned())
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            ui::button("discard")
                                .debug_selector(|| "env-prompt-discard".to_owned())
                                .label("Don't save")
                                .with_variant(ButtonVariant::Danger)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    discard.update(cx, |_, cx| done(cx)).ok();
                                }),
                        )
                        .child(
                            ui::button("save")
                                .debug_selector(|| "env-prompt-save".to_owned())
                                .primary()
                                .label("Save")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    save.update(cx, |this, cx| {
                                        this.save(window, cx, move |ok, _, cx| {
                                            if ok {
                                                done(cx);
                                            }
                                        });
                                    })
                                    .ok();
                                }),
                        ),
                )
        });
    }

    // ----- Making, renaming, copying, deleting -----

    fn start_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_name(None, window, cx);
    }

    fn start_rename(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.start_name(Some(name.to_owned()), window, cx);
    }

    fn start_name(
        &mut self,
        renaming: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = renaming.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(value)
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.finish_name(window, cx),
                InputEvent::Change => {
                    if let Some(field) = &mut this.name_field {
                        field.error = None;
                        cx.notify();
                    }
                }
                InputEvent::Blur => {
                    // Leaving an untouched field puts it away.
                    let untouched = this.name_field.as_ref().is_some_and(|f| {
                        let text = f.input.read(cx).value();
                        text.trim().is_empty() || f.renaming.as_deref() == Some(text.trim())
                    });
                    if untouched {
                        this.cancel_name(window, cx);
                    }
                }
                InputEvent::Focus => {}
            }
        });
        self.name_field = Some(NameField {
            renaming,
            input,
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn cancel_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.name_field.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn finish_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = &self.name_field else {
            return;
        };
        let name = field.input.read(cx).value().trim().to_owned();
        let renaming = field.renaming.clone();
        if name.is_empty() || renaming.as_deref() == Some(name.as_str()) {
            self.cancel_name(window, cx);
            return;
        }
        let collection = Arc::clone(&self.collection);
        let store = self.store.clone();
        let secret_names = renaming
            .as_deref()
            .and_then(|old| self.position(old))
            .map_or_else(Vec::new, |ix| self.drafts[ix].secret_names());
        cx.spawn_in(window, async move |this, cx| {
            let old = renaming.clone();
            let result = cx
                .background_spawn(async move {
                    match &old {
                        None => collection
                            .create_environment(&name)
                            .map_err(|e| e.to_string()),
                        Some(old) => {
                            let new = collection
                                .rename_environment(old, &name)
                                .map_err(|e| e.to_string())?;
                            if let Some(store) = store {
                                let names = secret_names.iter().map(String::as_str);
                                secrets::move_environment(store.as_ref(), old, &new, names)
                                    .map_err(|e| {
                                        format!("Renamed, but its secrets stayed behind: {e}")
                                    })?;
                            }
                            Ok(new)
                        }
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(new) => this.named(renaming.as_deref(), &new, window, cx),
                Err(err) => {
                    if let Some(field) = &mut this.name_field {
                        field.error = Some(capitalized(&err).into());
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// An environment was made (`old` is `None`) or renamed.
    fn named(&mut self, old: Option<&str>, new: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name_field = None;
        match old.and_then(|old| self.position(old)) {
            Some(ix) => {
                new.clone_into(&mut self.drafts[ix].saved.name);
                new.clone_into(&mut self.drafts[ix].edited.name);
                let old = old.unwrap_or_default().to_owned();
                self.session
                    .update(cx, |s, cx| s.environment_renamed(&old, new, cx));
            }
            None => self.drafts.push(Draft::new(Environment {
                name: new.to_owned(),
                color: None,
                variables: Vec::new(),
            })),
        }
        self.shown = Some(Shown::Environment(new.to_owned()));
        self.show_table(window, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn duplicate(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.position(name) else {
            return;
        };
        let source = self.drafts[ix].clone();
        let collection = Arc::clone(&self.collection);
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let from = source.saved.clone();
            let result = cx
                .background_spawn(async move {
                    let copy = collection
                        .duplicate_environment(&from.name)
                        .map_err(|e| e.to_string())?;
                    if let Some(store) = store {
                        let names = from.variables.iter().filter(|v| v.secret);
                        let names = names.map(|v| v.name.as_str());
                        secrets::copy_environment(store.as_ref(), &from.name, &copy, names)
                            .map_err(|e| format!("Copied, but not its secrets: {e}"))?;
                    }
                    Ok::<_, String>(copy)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(copy) => {
                        this.drafts.push(Draft::new(Environment {
                            name: copy.clone(),
                            color: source.saved.color.clone(),
                            variables: source.saved.variables.clone(),
                        }));
                        this.shown = Some(Shown::Environment(copy));
                        this.show_table(window, cx);
                    }
                    Err(err) => this.error = Some(capitalized(&err).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn confirm_delete(name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let name = name.to_owned();
        ui::open_alert_dialog(window, cx, move |alert, _, cx| {
            let this = this.clone();
            let name = name.clone();
            alert
                .title(format!("Delete “{name}”?"))
                .footer(ui::dialog::buttons(
                    ui::dialog::ok("Delete environment").danger(),
                    cx,
                ))
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.delete(&name, window, cx))
                        .ok();
                    true
                })
        });
    }

    fn delete(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.position(name) else {
            return;
        };
        let names = self.drafts[ix].secret_names();
        let collection = Arc::clone(&self.collection);
        let store = self.store.clone();
        let name = name.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let deleted = name.clone();
            let result = cx
                .background_spawn(async move {
                    collection
                        .delete_environment(&deleted)
                        .map_err(|e| e.to_string())?;
                    if let Some(store) = store {
                        let names = names.iter().map(String::as_str);
                        secrets::delete_environment(store.as_ref(), &deleted, names).map_err(
                            |e| format!("Deleted, but its secrets are still stored: {e}"),
                        )?;
                    }
                    Ok::<_, String>(())
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        if let Some(ix) = this.position(&name) {
                            this.drafts.remove(ix);
                        }
                        this.session
                            .update(cx, |s, cx| s.environment_deleted(&name, cx));
                        if this.shown == Some(Shown::Environment(name.clone()))
                            || (this.shown == Some(Shown::Compare) && this.drafts.len() < 2)
                        {
                            this.shown = this
                                .drafts
                                .get(ix.min(this.drafts.len().saturating_sub(1)))
                                .map(|d| Shown::Environment(d.name().to_owned()));
                            this.show_table(window, cx);
                        }
                    }
                    Err(err) => this.error = Some(capitalized(&err).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_confirm(&mut self, name: &str, confirm: bool, cx: &mut Context<Self>) {
        let result = self
            .session
            .update(cx, |s, cx| s.set_confirms(name, confirm, cx));
        if let Err(err) = result {
            self.error = Some(err.into());
        }
        cx.notify();
    }

    // ----- Drawing -----

    fn render_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let (panel, secondary) = (colors.panel, colors.text_secondary);
        let border = cx.theme().border;
        let compare = self.drafts.len() > 1;
        let new_field = self
            .name_field
            .as_ref()
            .filter(|f| f.renaming.is_none())
            .map(|f| Self::render_name_field(f, cx));
        let items: Vec<AnyElement> = self
            .drafts
            .iter()
            .enumerate()
            .map(|(ix, draft)| self.render_nav_item(ix, draft, cx))
            .collect();
        v_flex()
            .id("nav")
            .role(gpui::Role::TabList)
            .aria_label("Environments")
            .aria_orientation(gpui::Orientation::Vertical)
            .w(px(NAV_WIDTH))
            .flex_none()
            .h_full()
            .py_3()
            .px_2()
            .gap_0p5()
            .bg(panel)
            .rounded_tl(ui::dialog::INNER_RADIUS)
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .id("title")
                    .role(gpui::Role::Heading)
                    .aria_level(1)
                    .aria_label("Environments")
                    .px_2()
                    .pb_2()
                    .text_size(px(15.0))
                    .font_bold()
                    .child("Environments"),
            )
            .child(
                v_flex()
                    .id("environment-list")
                    .flex_shrink(1.0)
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_0p5()
                    .children(items)
                    .children(new_field),
            )
            .when(
                !self.loading
                    && self
                        .name_field
                        .as_ref()
                        .is_none_or(|f| f.renaming.is_some()),
                |d| d.child(Self::render_new_row(secondary, cx)),
            )
            .when(compare, |d| {
                d.child(div().h(px(1.0)).mx_1p5().my_2().bg(border))
                    .child(self.render_compare_row(secondary, cx))
            })
    }

    fn render_new_row(secondary: gpui::Hsla, cx: &mut Context<Self>) -> impl IntoElement {
        nav_row(
            "new-environment",
            false,
            cx,
            h_flex()
                .gap_2()
                .text_color(secondary)
                .child(Icon::new(IconName::Plus).size(px(14.0)))
                .child("New environment"),
        )
        .role(gpui::Role::Button)
        .aria_label("New environment")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.start_new(window, cx);
        }))
    }

    fn render_compare_row(
        &self,
        secondary: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.shown == Some(Shown::Compare);
        nav_row(
            "compare",
            selected,
            cx,
            h_flex()
                .gap_2()
                .child(
                    Icon::empty()
                        .path("icons/columns-3.svg")
                        .size(px(14.0))
                        .text_color(secondary),
                )
                .child("Compare"),
        )
        .role(gpui::Role::Tab)
        .aria_label("Compare")
        .aria_selected(selected)
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.show(Shown::Compare, window, cx);
        }))
    }

    fn render_nav_item(&self, ix: usize, draft: &Draft, cx: &mut Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let name = draft.name().to_owned();
        if let Some(field) = self
            .name_field
            .as_ref()
            .filter(|f| f.renaming.as_deref() == Some(name.as_str()))
        {
            return Self::render_name_field(field, cx);
        }
        let selected = self.shown == Some(Shown::Environment(name.clone()));
        let count = draft.edited.variables.len();
        let label = h_flex()
            .w_full()
            .gap_2()
            .child(
                env_color::marker(env_color::of(&draft.edited), cx)
                    .size(px(12.0))
                    .flex_none(),
            )
            .child(div().flex_1().min_w_0().truncate().child(name.clone()))
            .when(draft.is_dirty(), |d| {
                d.child(div().size(px(7.0)).rounded_full().bg(colors.accent_text))
            })
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(colors.text_secondary)
                    .child(count.to_string()),
            );
        let this = cx.entity().downgrade();
        let (rename, copy, delete) = (name.clone(), name.clone(), name.clone());
        let (t1, t2, t3) = (this.clone(), this.clone(), this);
        let variables = match count {
            1 => "1 variable".to_owned(),
            n => format!("{n} variables"),
        };
        nav_row(("environment", ix), selected, cx, label)
            .role(gpui::Role::Tab)
            .aria_label(name.clone())
            .aria_selected(selected)
            .aria_description(if draft.is_dirty() {
                format!("{variables}, unsaved changes")
            } else {
                variables
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() > 1 {
                    this.start_rename(&name, window, cx);
                } else {
                    this.show(Shown::Environment(name.clone()), window, cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                let (t1, t2, t3) = (t1.clone(), t2.clone(), t3.clone());
                let (rename, copy, delete) = (rename.clone(), copy.clone(), delete.clone());
                menu.item(
                    PopupMenuItem::new("Rename")
                        .icon(Icon::empty().path("icons/pencil.svg"))
                        .on_click(move |_, window, cx| {
                            t1.update(cx, |this, cx| this.start_rename(&rename, window, cx))
                                .ok();
                        }),
                )
                .item(
                    PopupMenuItem::new("Duplicate")
                        .icon(IconName::Copy)
                        .on_click(move |_, window, cx| {
                            t2.update(cx, |this, cx| this.duplicate(&copy, window, cx))
                                .ok();
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Delete")
                        .icon(Icon::empty().path("icons/trash.svg"))
                        .danger()
                        .on_click(move |_, window, cx| {
                            t3.update(cx, |_, cx| Self::confirm_delete(&delete, window, cx))
                                .ok();
                        }),
                )
            })
            .into_any_element()
    }

    fn render_name_field(field: &NameField, cx: &mut Context<Self>) -> AnyElement {
        let _danger = cx.theme().danger;
        v_flex()
            .gap_1()
            .px_1()
            .py_0p5()
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.cancel_name(window, cx)))
            // Escape here cancels the rename outright.
            .child(
                ui::input(&field.input)
                    .small()
                    .error(field.error.is_some())
                    .restore_on_escape(false),
            )
            .children(
                field
                    .error
                    .clone()
                    .map(|error| ui::field_error(error, cx).px_1()),
            )
            .into_any_element()
    }

    /// The shown environment's colour, which opens the picker.
    fn render_color_button(&self, draft: &Draft, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self.picker.clone();
        let this = cx.entity().downgrade();
        Popover::new("color-picker")
            .track_focus(&picker.focus_handle(cx))
            .anchor(Anchor::TopLeft)
            .offset(px(ui::MENU_GAP))
            .open(self.picker_open)
            .on_open_change(move |open, window, cx| {
                this.update(cx, |this, cx| this.set_picker_open(*open, window, cx))
                    .ok();
            })
            .trigger(
                ui::button("color")
                    .debug_selector(|| "env-color".to_owned())
                    .ghost()
                    .small()
                    .w(px(28.0))
                    .ml(px(-6.0))
                    .px_0()
                    .accessibility_label("Colour")
                    .tooltip("Colour")
                    .child(
                        env_color::marker(env_color::of(&draft.edited), cx)
                            .size(px(18.0))
                            .flex_none(),
                    ),
            )
            .content(move |_, _, _| picker.clone())
    }

    fn render_header(&self, draft: &Draft, cx: &mut Context<Self>) -> impl IntoElement {
        let color = self.render_color_button(draft, cx).into_any_element();
        let colors = theme::colors(cx);
        let name = draft.name().to_owned();
        let file = self.collection.environment_file(&name);
        let confirms = self.session.read(cx).confirms(&name);
        h_flex()
            .h(px(52.0))
            .flex_none()
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(color)
            .child(
                div()
                    .ml(px(-6.0))
                    .text_size(px(15.0))
                    .font_semibold()
                    .truncate()
                    .child(name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(file.to_string_lossy().into_owned()),
            )
            .child(
                ui::switch("confirm-before-sending")
                    .small()
                    .checked(confirms)
                    .label("Confirm before sending")
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.set_confirm(&name, *checked, cx);
                    })),
            )
    }

    fn render_compare(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let mut names: Vec<&str> = Vec::new();
        for draft in &self.drafts {
            for var in &draft.edited.variables {
                if !var.name.is_empty() && !names.contains(&var.name.as_str()) {
                    names.push(&var.name);
                }
            }
        }
        let column = |d: gpui::Div| d.flex_1().min_w(px(140.0)).truncate();
        let header = h_flex()
            .px_4()
            .py_2()
            .gap_4()
            .text_size(px(11.5))
            .font_semibold()
            .text_color(colors.text_secondary)
            .border_b_1()
            .border_color(theme.border)
            .child(column(div()).child("Name"))
            .children(self.drafts.iter().map(|d| {
                column(div()).child(
                    h_flex()
                        .gap_1p5()
                        .children(env_color::of(&d.edited).map(|color| {
                            env_color::marker(Some(color), cx)
                                .size(px(10.0))
                                .flex_none()
                        }))
                        .child(div().min_w_0().truncate().child(d.name().to_owned())),
                )
            }));
        let rows = names.iter().map(|name| {
            h_flex()
                .px_4()
                .h(px(32.0))
                .gap_4()
                .border_b_1()
                .border_color(theme.border)
                .font_family("JetBrains Mono")
                .text_size(px(12.0))
                .child(
                    column(div())
                        .text_color(colors.variable)
                        .child((*name).to_owned()),
                )
                .children(self.drafts.iter().map(|draft| {
                    let var = draft.edited.variables.iter().find(|v| v.name == *name);
                    let cell = column(div());
                    match var {
                        None => cell.text_color(theme.danger).child("missing"),
                        Some(v) if v.secret && v.value.is_empty() => cell
                            .text_color(colors.text_secondary)
                            .italic()
                            .child("not set"),
                        Some(v) if v.secret => cell.child("••••••••"),
                        Some(v) if v.value.is_empty() => cell
                            .text_color(colors.text_secondary)
                            .italic()
                            .child("empty"),
                        Some(v) => cell.child(v.value.clone()),
                    }
                    .when(var.is_some_and(|v| !v.enabled), |d| d.opacity(0.5))
                }))
        });
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(px(52.0))
                    .flex_none()
                    .px_4()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_semibold()
                            .child("Compare environments"),
                    ),
            )
            .child(
                div()
                    .id("compare")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .child(v_flex().min_w_full().child(header).children(rows)),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .when(!self.loading, |d| {
                d.child(
                    div()
                        .text_color(colors.text_secondary)
                        .child("No environments"),
                )
                .child(
                    ui::button("first-environment")
                        .outline()
                        .icon(IconName::Plus)
                        .label("New environment")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.start_new(window, cx);
                        })),
                )
            })
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        match (&self.shown, self.shown_draft().cloned()) {
            (Some(Shown::Compare), _) => self.render_compare(cx).into_any_element(),
            (_, Some(draft)) => v_flex()
                .size_full()
                .child(self.render_header(&draft, cx))
                .child(
                    div()
                        .id("variables")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .child(self.table.clone()),
                )
                .into_any_element(),
            _ => self.render_empty(cx).into_any_element(),
        }
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let dirty = self.is_dirty();
        h_flex()
            .h(px(52.0))
            .flex_none()
            .px_4()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(colors.panel)
            .rounded_b(ui::dialog::INNER_RADIUS)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .children(self.error.clone()),
            )
            .child(ui::button("close").label("Close").on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.request_close(window, cx);
                },
            )))
            .child(
                ui::button("save")
                    .primary()
                    .label("Save")
                    .loading(self.saving)
                    .inactive(!dirty || self.saving)
                    .tooltip_with_action("Save", &SaveRequest, Some(actions::ENVIRONMENTS))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.save(window, cx, |_, _, _| {});
                    })),
            )
    }
}

/// A row of the list on the left.
fn nav_row(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    cx: &App,
    content: impl IntoElement,
) -> gpui::Stateful<gpui::Div> {
    let colors = theme::colors(cx);
    let hover = cx.theme().list_hover;
    div()
        .id(id.into())
        .h(px(32.0))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(cx.theme().radius)
        .cursor_pointer()
        .when(selected, |d| d.bg(colors.selected).font_medium())
        .when(!selected, |d| d.hover(|d| d.bg(hover)))
        .child(content)
}

/// The table rows for an environment: its variables as pairs, and which
/// are secret.
fn rows(environment: &Environment) -> (Vec<KeyValue>, Vec<bool>) {
    environment
        .variables
        .iter()
        .map(|v| {
            (
                KeyValue {
                    name: v.name.clone(),
                    value: v.value.clone(),
                    enabled: v.enabled,
                },
                v.secret,
            )
        })
        .unzip()
}

/// Writes one environment's file, then its secret values.
fn save_one(path: &std::path::Path, draft: &Draft, store: &dyn SecretStore) -> Result<(), String> {
    let mut file = EnvironmentFile::open(path).map_err(|e| e.to_string())?;
    file.set_environment(&draft.edited);
    file.save().map_err(|e| e.to_string())?;
    secrets::save_values(store, &draft.saved, &draft.edited).map_err(|e| e.to_string())
}

fn capitalized(message: &str) -> String {
    crate::engine::capitalized(message)
}

impl Focusable for EnvEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EnvEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (window.viewport_size().height - px(96.0)).min(px(MAX_HEIGHT));
        v_flex()
            .id("environments")
            .key_context(actions::ENVIRONMENTS)
            .track_focus(&self.focus)
            .w_full()
            .h(height)
            .overflow_hidden()
            .rounded(ui::dialog::INNER_RADIUS)
            .on_action(cx.listener(|this, _: &SaveRequest, window, cx| {
                this.save(window, cx, |_, _, _| {});
            }))
            .on_action(cx.listener(|this, _: &CloseDialog, window, cx| {
                this.request_close(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                this.request_close(window, cx);
            }))
            // The dialog sits outside the workspace, so quitting is passed
            // on from here once the dialog is done.
            .on_action(cx.listener(|this, _: &Quit, window, cx| {
                this.close(true, window, cx);
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_nav(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_main(cx)),
                    ),
            )
            .child(self.render_footer(cx))
    }
}

/// Opens the Environments dialog over the window. `selected` is the
/// environment to show first. The caller closes the dialog on
/// [`EnvEditorEvent`]s.
pub fn open_dialog(
    session: Entity<Session>,
    selected: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EnvEditor> {
    let editor = cx.new(|cx| EnvEditor::new(session, selected, None, window, cx));
    let content = editor.clone();
    ui::open_dialog(window, cx, move |dialog, _, _| {
        dialog
            .w(px(WIDTH))
            .p_0()
            .close_button(false)
            .keyboard(false)
            .overlay_closable(false)
            .child(content.clone())
    });
    let focus = editor.focus_handle(cx);
    window.focus(&focus, cx);
    editor
}

#[cfg(test)]
mod ui_tests;
