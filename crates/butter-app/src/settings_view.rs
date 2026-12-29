//! The settings of a folder, or of the whole collection, in a tab: the
//! headers, auth, variables, scripts and docs that the requests inside
//! inherit.
//!
//! Like a request, the view keeps the settings as they are on disk and as
//! edited. Saving writes the edited copy through [`SettingsFile`], which
//! changes only the parts that differ and creates a folder's settings file
//! when it has none yet.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Node, SettingsFile};
use butter_core::model::{Auth, Defaults, KeyValue};
use butter_core::sending::{Part, Spot};
use butter_core::specification;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::tab::TabBar;
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::actions::{
    ConvertCollection, ExportCollection, LeaveEditor, RemoveCollection, RevertEditor,
};
use crate::agents;
use crate::agents_view::{AgentsView, AgentsViewEvent};
use crate::auth_editor::{AuthEditor, AuthEditorEvent};
use crate::certificates_view::{CertificatesView, CertificatesViewEvent};
use crate::code_editor::CodeEditor;
use crate::docs_editor::{DocsEditor, DocsEditorEvent};
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::proxy_view::{ProxyView, ProxyViewEvent};
use crate::python_view::{PythonView, PythonViewEvent};
use crate::script_editor::{ScriptEditorEvent, ScriptTexts, ScriptsEditor, TestsEditor};
use crate::script_help::ScriptPlace;
use crate::session::Session;
use crate::theme;
use crate::ui;
use crate::var_scope::{CollectionVars, VarScope};

/// The parts of the settings, each on its own tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Headers,
    Auth,
    Vars,
    Script,
    Tests,
    Docs,
    /// The collection's only.
    Certificates,
    /// The collection's only.
    Proxy,
    /// A `.butter` collection's only.
    Python,
    /// The collection's only, while AI agents are turned on.
    Agents,
}

impl Section {
    const ALL: [Section; 10] = [
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Script,
        Section::Tests,
        Section::Docs,
        Section::Certificates,
        Section::Proxy,
        Section::Python,
        Section::Agents,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Headers => "Headers",
            Section::Auth => "Auth",
            Section::Vars => "Vars",
            Section::Script => "Script",
            Section::Tests => "Tests",
            Section::Docs => "Docs",
            Section::Certificates => "Certificates",
            Section::Proxy => "Proxy",
            Section::Python => "Python",
            Section::Agents => "Agents",
        }
    }
}

/// The lists edited as tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Headers,
    VarsBefore,
    VarsAfter,
}

impl List {
    const ALL: [List; 3] = [List::Headers, List::VarsBefore, List::VarsAfter];

    fn of(self, defaults: &Defaults) -> &Vec<KeyValue> {
        match self {
            List::Headers => &defaults.headers,
            List::VarsBefore => &defaults.vars_pre_request,
            List::VarsAfter => &defaults.vars_post_response,
        }
    }

    fn of_mut(self, defaults: &mut Defaults) -> &mut Vec<KeyValue> {
        match self {
            List::Headers => &mut defaults.headers,
            List::VarsBefore => &mut defaults.vars_pre_request,
            List::VarsAfter => &mut defaults.vars_post_response,
        }
    }
}

pub enum SettingsViewEvent {
    /// The settings were edited, saved, or replaced from disk.
    Changed,
    Notice(String),
}

pub struct SettingsView {
    collection_vars: Arc<CollectionVars>,
    session: Entity<Session>,
    /// What the headers and auth can use.
    scope: Entity<VarScope>,
    /// The folder, relative to the collection root; empty for the
    /// collection.
    dir: PathBuf,
    /// The folder's or the collection's name.
    name: String,
    /// The settings as they are on disk.
    saved: Defaults,
    /// The settings as edited.
    draft: Defaults,
    /// A newer version on disk, while there are unsaved edits.
    conflict: Option<Defaults>,
    /// The folder is gone from disk.
    missing: bool,
    saving: bool,
    section: Section,
    /// One table per [`List`], in that order.
    tables: [Entity<KvTable>; 3],
    auth: Entity<AuthEditor>,
    docs: Entity<DocsEditor>,
    scripts: Entity<ScriptsEditor>,
    /// The test script: folders and collections have no assertions.
    tests: Entity<TestsEditor>,
    /// The collection's certificates on this machine; none for a folder.
    certificates: Option<Entity<CertificatesView>>,
    /// The collection's proxy on this machine; none for a folder.
    proxy: Option<Entity<ProxyView>>,
    /// The collection's Python on this machine; none for a folder or a
    /// `.bru` collection.
    python: Option<Entity<PythonView>>,
    /// What AI agents may do with the collection; none for a folder.
    agents: Option<Entity<AgentsView>>,
    /// Whether the collection has an API spec; never for a folder.
    has_spec: bool,
    /// The collection last looked at for one, and the looking.
    looked_at: Option<Arc<Collection>>,
    looking: Task<()>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsViewEvent> for SettingsView {}

/// The name and settings of the folder `dir` as the collection read them,
/// or of the collection when `dir` is empty. `None` when there is no such
/// folder.
pub fn settings_of(collection: &Collection, dir: &Path) -> Option<(String, Defaults)> {
    if dir.as_os_str().is_empty() {
        return Some((collection.name.clone(), collection.defaults.clone()));
    }
    match collection.find(dir) {
        Some(Node::Folder(folder)) => Some((folder.name.clone(), folder.defaults.clone())),
        _ => None,
    }
}

/// The settings file of the folder `dir`, relative to the collection root,
/// whether it exists yet or not.
pub fn settings_path(collection: &Collection, dir: &Path) -> PathBuf {
    if dir.as_os_str().is_empty() {
        PathBuf::from(collection.format.collection_file())
    } else {
        dir.join(collection.format.folder_file())
    }
}

/// The folder whose settings file `path` is (empty for the collection's),
/// if it is one.
pub fn settings_dir(collection: &Collection, path: &Path) -> Option<PathBuf> {
    let format = collection.format;
    if path == Path::new(format.collection_file()) {
        return Some(PathBuf::new());
    }
    (path.file_name()? == format.folder_file())
        .then(|| path.parent().map(Path::to_path_buf))
        .flatten()
        .filter(|dir| !dir.as_os_str().is_empty())
}

impl SettingsView {
    #[allow(
        clippy::too_many_lines,
        reason = "one view's fields, each wired to its editor"
    )]
    pub fn new(
        collection_vars: Arc<CollectionVars>,
        session: Entity<Session>,
        dir: PathBuf,
        name: String,
        defaults: Defaults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = cx.new(|cx| {
            let session = session.read(cx);
            VarScope::for_settings(
                Arc::clone(&collection_vars),
                &dir,
                &defaults,
                session.environment(),
                session.captured(),
            )
        });
        let mut subscriptions = vec![cx.observe(&session, |this, _, cx| {
            this.update_scope(cx);
            this.look_for_spec(cx);
        })];
        let tables = List::ALL.map(|list| {
            let (table, subscription) = Self::make_table(list, &defaults, &scope, window, cx);
            subscriptions.push(subscription);
            table
        });
        let is_collection = dir.as_os_str().is_empty();
        let auth = cx.new(|cx| {
            let editor = AuthEditor::new(defaults.auth.clone(), scope.clone(), window, cx);
            if is_collection {
                editor.without_inherit()
            } else {
                editor
            }
        });
        subscriptions.push(cx.subscribe_in(
            &auth,
            window,
            |this, auth, AuthEditorEvent::Changed, _, cx| {
                this.draft.auth = auth.read(cx).auth().clone();
                Self::edited(cx);
            },
        ));
        let folder = collection_vars.root().join(&dir);
        let docs = cx.new(|_| DocsEditor::new(folder, defaults.docs.clone()));
        subscriptions.push(cx.subscribe_in(
            &docs,
            window,
            |this, docs, DocsEditorEvent::Changed, _, cx| {
                this.draft.docs = docs.read(cx).docs().map(str::to_owned);
                Self::edited(cx);
            },
        ));
        let python =
            session.read(cx).collection().format == butter_core::collection::Format::Butter;
        let place = ScriptPlace {
            session: session.downgrade(),
            scope: scope.clone(),
            stem: collection_vars.root().join(&dir).join(if is_collection {
                "collection"
            } else {
                "folder"
            }),
        };
        let (scripts, tests) =
            Self::make_script_editors(&defaults, python, &place, &mut subscriptions, window, cx);
        let certificates = is_collection.then(|| {
            let view = cx.new(|cx| CertificatesView::new(session.clone(), cx));
            subscriptions.push(cx.observe(&view, |_, _, cx| cx.notify()));
            subscriptions.push(cx.subscribe(
                &view,
                |_, _, CertificatesViewEvent::Notice(message), cx| {
                    cx.emit(SettingsViewEvent::Notice(message.clone()));
                },
            ));
            view
        });
        let python_view = (is_collection && python).then(|| {
            let view = cx.new(|cx| PythonView::new(session.clone(), window, cx));
            subscriptions.push(cx.subscribe(
                &view,
                |_, _, PythonViewEvent::Notice(message), cx| {
                    cx.emit(SettingsViewEvent::Notice(message.clone()));
                },
            ));
            view
        });
        let proxy = is_collection.then(|| {
            let view = cx.new(|cx| ProxyView::new(session.clone(), window, cx));
            subscriptions.push(
                cx.subscribe(&view, |_, _, ProxyViewEvent::Notice(message), cx| {
                    cx.emit(SettingsViewEvent::Notice(message.clone()));
                }),
            );
            view
        });
        let agents = is_collection.then(|| {
            let view = cx.new(|cx| AgentsView::new(session.clone(), window, cx));
            subscriptions.push(cx.subscribe(
                &view,
                |_, _, AgentsViewEvent::Notice(message), cx| {
                    cx.emit(SettingsViewEvent::Notice(message.clone()));
                },
            ));
            // The tab is there only while they are turned on.
            subscriptions.push(cx.observe_global::<agents::State>(|_, cx| cx.notify()));
            view
        });
        let mut this = Self {
            collection_vars,
            session,
            scope,
            dir,
            name,
            saved: defaults.clone(),
            draft: defaults,
            conflict: None,
            missing: false,
            saving: false,
            section: Section::Headers,
            tables,
            auth,
            docs,
            scripts,
            tests,
            certificates,
            proxy,
            python: python_view,
            agents,
            has_spec: false,
            looked_at: None,
            looking: Task::ready(()),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.look_for_spec(cx);
        this
    }

    /// Finds out whether the collection has an API spec, once each time it
    /// is read.
    fn look_for_spec(&mut self, cx: &mut Context<Self>) {
        let collection = self.session.read(cx).collection();
        let same = |last: &Arc<Collection>| Arc::ptr_eq(last, collection);
        if !self.is_collection() || self.looked_at.as_ref().is_some_and(same) {
            return;
        }
        let collection = Arc::clone(collection);
        self.looked_at = Some(Arc::clone(&collection));
        self.looking = cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { !specification::files(&collection).is_empty() })
                .await;
            this.update(cx, |this, cx| {
                this.has_spec = found;
                cx.notify();
            })
            .ok();
        });
    }

    #[cfg(test)]
    pub fn has_spec(&self) -> bool {
        self.has_spec
    }

    fn set_checks_responses(&mut self, check: bool, cx: &mut Context<Self>) {
        let saved = self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_checks_responses(check), cx)
        });
        if let Err(message) = saved {
            cx.emit(SettingsViewEvent::Notice(message));
        }
        cx.notify();
    }

    /// The Script and Tests sections' editors.
    fn make_script_editors(
        defaults: &Defaults,
        python: bool,
        place: &ScriptPlace,
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<ScriptsEditor>, Entity<TestsEditor>) {
        let scripts = cx
            .new(|cx| ScriptsEditor::new(&script_texts(defaults), python, Some(place), window, cx));
        subscriptions.push(cx.subscribe(
            &scripts,
            |this, scripts, ScriptEditorEvent::Changed, cx| {
                if let Some(texts) = scripts.update(cx, |s, cx| s.take_changed(cx)) {
                    set_script_texts(&mut this.draft, texts);
                    Self::edited(cx);
                }
            },
        ));
        let tests = cx.new(|cx| {
            TestsEditor::new(
                "settings-assertions",
                None,
                defaults.tests.as_deref(),
                python,
                defaults.python.tests.as_deref(),
                Some(place),
                window,
                cx,
            )
        });
        subscriptions.push(
            cx.subscribe(&tests, |this, tests, ScriptEditorEvent::Changed, cx| {
                if let Some(change) = tests.update(cx, |t, cx| t.take_changed(cx)) {
                    this.draft.tests = change.tests;
                    this.draft.python.tests = change.python;
                    Self::edited(cx);
                }
            }),
        );
        (scripts, tests)
    }

    fn make_table(
        list: List,
        defaults: &Defaults,
        scope: &Entity<VarScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<KvTable>, Subscription) {
        let options = match list {
            List::Headers => Options::new(Shape::Free, ["Header", "Value"]).headers(),
            _ => Options::new(Shape::Free, ["Name", "Value"]),
        }
        .vars(scope.clone());
        let pairs = list.of(defaults).clone();
        let id = format!("settings-{list:?}").to_lowercase();
        let title = match list {
            List::Headers => "",
            List::VarsBefore => "Before the request",
            List::VarsAfter => "From the response",
        };
        let table = cx.new(|cx| {
            let mut table = KvTable::new(id, options, &pairs, window, cx);
            table.set_title(title);
            table
        });
        let subscription = cx.subscribe_in(
            &table,
            window,
            move |this, table, KvTableEvent::Changed, _, cx| {
                *list.of_mut(&mut this.draft) = table.read(cx).pairs().to_vec();
                if list == List::VarsBefore {
                    this.update_scope(cx);
                }
                Self::edited(cx);
            },
        );
        (table, subscription)
    }

    /// The settings file, relative to the collection root.
    pub fn path(&self) -> PathBuf {
        settings_path(self.collection_vars.collection(), &self.dir)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The folder, relative to the collection root; empty for the
    /// collection.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn is_collection(&self) -> bool {
        self.dir.as_os_str().is_empty()
    }

    /// Whether there are edits that aren't saved.
    pub fn is_dirty(&self) -> bool {
        !same_settings(&self.draft, &self.saved)
    }

    #[cfg(test)]
    pub fn draft(&self) -> &Defaults {
        &self.draft
    }

    #[cfg(test)]
    pub fn table(&self, ix: usize) -> Entity<KvTable> {
        self.tables[ix].clone()
    }

    #[cfg(test)]
    pub fn scope(&self) -> Entity<VarScope> {
        self.scope.clone()
    }

    #[cfg(test)]
    pub fn certificates(&self) -> Option<Entity<CertificatesView>> {
        self.certificates.clone()
    }

    #[cfg(test)]
    pub fn proxy(&self) -> Option<Entity<ProxyView>> {
        self.proxy.clone()
    }

    #[cfg(test)]
    pub fn python(&self) -> Option<Entity<PythonView>> {
        self.python.clone()
    }

    #[cfg(test)]
    pub fn agents(&self) -> Option<Entity<AgentsView>> {
        self.agents.clone()
    }

    #[cfg(test)]
    pub fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    #[cfg(test)]
    pub fn section(&self) -> Section {
        self.section
    }

    /// Shows a script at a line. Folders and collections have no
    /// assertions: those show the Tests section.
    pub fn go_to(&mut self, spot: &Spot, window: &mut Window, cx: &mut Context<Self>) {
        self.section = match spot.part {
            Part::PreRequest | Part::PostResponse => Section::Script,
            Part::Tests | Part::Assertions => Section::Tests,
        };
        cx.notify();
        let line = spot.line;
        match spot.part {
            Part::PreRequest | Part::PostResponse => {
                let post = spot.part == Part::PostResponse;
                self.scripts
                    .update(cx, |e, cx| e.go_to(post, spot.python, line, window, cx));
            }
            Part::Tests => self
                .tests
                .update(cx, |e, cx| e.go_to_line(spot.python, line, window, cx)),
            Part::Assertions => {}
        }
    }

    pub fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }

    /// The folder was renamed or moved: `path` is its settings file's new
    /// path.
    pub fn set_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(dir) = path.parent() else {
            return;
        };
        self.dir = dir.to_path_buf();
        let folder = self.collection_vars.root().join(&self.dir);
        self.docs.update(cx, |docs, _| docs.set_folder(folder));
        self.update_scope(cx);
        cx.notify();
    }

    /// The collection as read again: the variables around may have changed.
    pub fn set_collection_vars(&mut self, vars: Arc<CollectionVars>, cx: &mut Context<Self>) {
        self.collection_vars = vars;
        self.update_scope(cx);
    }

    fn update_scope(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let scope = VarScope::for_settings(
            Arc::clone(&self.collection_vars),
            &self.dir,
            &self.draft,
            session.environment(),
            session.captured(),
        );
        self.scope.update(cx, |old, cx| {
            *old = scope;
            cx.notify();
        });
    }

    /// The settings as now read from disk. Without unsaved edits they simply
    /// replace what is shown; with them, the person chooses.
    pub fn disk_changed(
        &mut self,
        name: &str,
        defaults: &Defaults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.missing = false;
        if self.name != name {
            name.clone_into(&mut self.name);
            cx.emit(SettingsViewEvent::Changed);
        }
        if same_settings(defaults, &self.saved) {
            // Scripts aren't edited here; keep what the files now say.
            self.saved = defaults.clone();
            cx.notify();
            return;
        }
        if self.is_dirty() {
            self.conflict = Some(defaults.clone());
        } else {
            self.replace(defaults.clone(), window, cx);
        }
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    /// The folder is gone from disk, but there are unsaved edits worth
    /// keeping.
    pub fn set_missing(&mut self, cx: &mut Context<Self>) {
        self.missing = true;
        cx.notify();
    }

    fn replace(&mut self, defaults: Defaults, window: &mut Window, cx: &mut Context<Self>) {
        self.saved = defaults.clone();
        self.draft = defaults;
        self.conflict = None;
        for (list, table) in List::ALL.into_iter().zip(self.tables.clone()) {
            let pairs = list.of(&self.draft).clone();
            table.update(cx, |table, cx| table.set_pairs(&pairs, window, cx));
        }
        let (auth, docs) = (self.draft.auth.clone(), self.draft.docs.clone());
        self.auth.update(cx, |e, cx| e.set_auth(&auth, window, cx));
        self.docs
            .update(cx, |e, cx| e.set_docs(docs.as_deref(), window, cx));
        let d = &self.draft;
        let (scripts, tests, python) = (script_texts(d), d.tests.clone(), d.python.tests.clone());
        self.scripts
            .update(cx, |e, cx| e.set_scripts(&scripts, window, cx));
        self.tests.update(cx, |e, cx| {
            e.set_tests(&[], tests.as_deref(), python.as_deref(), window, cx);
        });
        self.update_scope(cx);
    }

    fn edited(cx: &mut Context<Self>) {
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    /// Discards the unsaved edits.
    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.conflict.take().unwrap_or_else(|| self.saved.clone());
        self.replace(saved, window, cx);
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    /// Puts back the saved docs, when they are being edited.
    /// Puts back the saved docs or script, whichever is being edited.
    fn revert_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_focus = |editor: &Entity<CodeEditor>, cx: &App| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        };
        let script_editors = self.scripts.read(cx).editors();
        let test_editors = self.tests.read(cx).editors();
        if self
            .docs
            .read(cx)
            .editor()
            .is_some_and(|e| has_focus(&e, cx))
        {
            let docs = self.saved.docs.clone();
            self.draft.docs.clone_from(&docs);
            self.docs
                .update(cx, |e, cx| e.set_docs(docs.as_deref(), window, cx));
        } else if let Some(focused) = script_editors.iter().position(|e| has_focus(e, cx)) {
            let saved = script_texts(&self.saved);
            let mut texts = script_texts(&self.draft);
            match focused {
                0 => texts.pre = saved.pre,
                1 => texts.post = saved.post,
                2 => texts.python_pre = saved.python_pre,
                _ => texts.python_post = saved.python_post,
            }
            set_script_texts(&mut self.draft, texts.clone());
            self.scripts
                .update(cx, |e, cx| e.set_scripts(&texts, window, cx));
        } else if let Some(focused) = test_editors.iter().position(|e| has_focus(e, cx)) {
            if focused == 0 {
                self.draft.tests.clone_from(&self.saved.tests);
            } else {
                self.draft.python.tests.clone_from(&self.saved.python.tests);
            }
            let (tests, python) = (self.draft.tests.clone(), self.draft.python.tests.clone());
            self.tests.update(cx, |e, cx| {
                e.set_tests(&[], tests.as_deref(), python.as_deref(), window, cx);
            });
        } else {
            return;
        }
        cx.emit(SettingsViewEvent::Changed);
        cx.notify();
    }

    /// Keeps the edits over a version changed on disk; saving overwrites it.
    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(disk) = self.conflict.take() {
            self.saved = disk;
        }
        cx.notify();
    }

    /// Writes the edits to disk, off the UI thread. Returns a task that
    /// finishes with whether it worked.
    pub fn save(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        if !self.is_dirty() || self.saving {
            return Task::ready(!self.saving);
        }
        self.saving = true;
        let collection = Arc::clone(self.collection_vars.collection());
        let dir = self.dir.clone();
        let defaults = self.draft.clone();
        cx.spawn(async move |this, cx| {
            let to_write = defaults.clone();
            let result = cx
                .background_spawn(async move {
                    let mut file = SettingsFile::open(&collection, &dir)?;
                    file.set_defaults(&to_write);
                    file.save()
                })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.saved = defaults;
                        this.conflict = None;
                        this.missing = false;
                        cx.emit(SettingsViewEvent::Changed);
                        cx.notify();
                        true
                    }
                    Err(err) => {
                        cx.emit(SettingsViewEvent::Notice(format!(
                            "Couldn't save the settings of “{}”: {err}",
                            this.name
                        )));
                        false
                    }
                }
            })
            .unwrap_or(false)
        })
    }

    // ----- Drawing -----

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let path = self.path().to_string_lossy().into_owned();
        let kind = if self.is_collection() {
            "Collection"
        } else {
            "Folder"
        };
        h_flex()
            .h(px(SETTINGS_BAR_HEIGHT))
            .flex_none()
            .px_3()
            .gap_2()
            .child(
                Icon::empty()
                    .path("icons/settings-2.svg")
                    .small()
                    .text_color(colors.text_secondary),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(colors.text_secondary)
                    .child(kind),
            )
            .child(
                div()
                    .min_w_0()
                    .font_semibold()
                    .truncate()
                    .child(self.name.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .ml_1()
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(path),
            )
            .when(self.is_collection(), |d| {
                d.child(div().flex_1())
                    .child(
                        ui::button("convert")
                            .small()
                            .ghost()
                            .label("Convert…")
                            .on_click(|_: &ClickEvent, window, cx| {
                                window.dispatch_action(Box::new(ConvertCollection), cx);
                            }),
                    )
                    .child(
                        ui::button("export")
                            .small()
                            .ghost()
                            .label("Export…")
                            .on_click(|_: &ClickEvent, window, cx| {
                                window.dispatch_action(Box::new(ExportCollection), cx);
                            }),
                    )
                    .child(
                        ui::button("remove-collection")
                            .debug_selector(|| "remove-collection".to_owned())
                            .small()
                            .ghost()
                            .label("Remove…")
                            .tooltip("Remove from Butter")
                            .on_click(|_: &ClickEvent, window, cx| {
                                window.dispatch_action(Box::new(RemoveCollection), cx);
                            }),
                    )
            })
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (message, actions): (&str, bool) = if self.conflict.is_some() {
            ("Changed on disk since you started editing.", true)
        } else if self.missing {
            ("The folder is gone from disk.", false)
        } else {
            return None;
        };
        Some(
            h_flex()
                .mx_3()
                .mb_2()
                .px_3()
                .py_1p5()
                .gap_2()
                .rounded(theme.radius)
                .bg(theme.warning.opacity(0.15))
                .child(div().flex_1().child(message))
                .when(actions, |d| {
                    d.child(
                        ui::button("reload-from-disk")
                            .small()
                            .label("Load from disk")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.revert(window, cx);
                            })),
                    )
                    .child(
                        ui::button("keep-mine")
                            .small()
                            .ghost()
                            .label("Keep my edits")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.keep_mine(cx)),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    /// Shows the section with this label, such as "Auth", when this view
    /// has one.
    pub fn show_labelled(&mut self, label: &str, cx: &mut Context<Self>) {
        if let Some(section) = self.sections(cx).find(|s| s.label() == label) {
            self.section = section;
            cx.notify();
        }
    }

    /// Whether the view has a section with this label.
    pub fn has_section(&self, label: &str, cx: &App) -> bool {
        self.sections(cx).any(|s| s.label() == label)
    }

    /// The sections shown: certificates, the proxy, Python and agents are
    /// the collection's only, Python a `.butter` collection's, and agents
    /// there only while they are turned on.
    fn sections(&self, cx: &App) -> impl Iterator<Item = Section> + use<> {
        let is_collection = self.certificates.is_some();
        let python = self.python.is_some();
        let agents = self.agents.is_some() && agents::enabled(cx);
        Section::ALL
            .into_iter()
            .filter(move |section| match section {
                Section::Certificates | Section::Proxy => is_collection,
                Section::Python => python,
                Section::Agents => agents,
                _ => true,
            })
    }

    /// The section shown: the first when the one chosen is gone.
    fn shown_section(&self, cx: &App) -> Section {
        self.sections(cx)
            .find(|s| *s == self.section)
            .unwrap_or(Section::Headers)
    }

    fn count(&self, section: Section, cx: &App) -> usize {
        let d = &self.draft;
        match section {
            Section::Headers => d.headers.len(),
            Section::Vars => d.vars_pre_request.len() + d.vars_post_response.len(),
            Section::Certificates => self
                .certificates
                .as_ref()
                .map_or(0, |view| view.read(cx).count()),
            Section::Auth
            | Section::Script
            | Section::Tests
            | Section::Docs
            | Section::Proxy
            | Section::Python
            | Section::Agents => 0,
        }
    }

    /// Whether a section without a count holds something, shown as a dot.
    fn is_set(&self, section: Section, cx: &App) -> bool {
        use crate::request_view::written;
        let d = &self.draft;
        match section {
            Section::Auth => !matches!(d.auth, Auth::None | Auth::Inherit),
            Section::Script => {
                written(d.script_pre_request.as_deref())
                    || written(d.script_post_response.as_deref())
                    || written(d.python.pre_request.as_deref())
                    || written(d.python.post_response.as_deref())
            }
            Section::Tests => written(d.tests.as_deref()) || written(d.python.tests.as_deref()),
            Section::Docs => written(d.docs.as_deref()),
            Section::Agents => agents::permissions(self.collection_vars.root(), cx).sends(),
            Section::Headers
            | Section::Vars
            | Section::Certificates
            | Section::Proxy
            | Section::Python => false,
        }
    }

    fn render_sections(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sections: Vec<Section> = self.sections(cx).collect();
        let shown = self.shown_section(cx);
        let selected = sections.iter().position(|s| *s == shown).unwrap_or(0);
        let this = cx.entity().downgrade();
        TabBar::new("settings-sections")
            .underline()
            .large()
            .px_3()
            .selected_index(selected)
            .children(sections.iter().map(|&s| {
                crate::request_view::section_tab(
                    s.label(),
                    self.count(s, cx),
                    self.is_set(s, cx),
                    cx,
                )
            }))
            .on_click(move |ix, _, cx| {
                this.update(cx, |this, cx| {
                    if let Some(section) = this.sections(cx).nth(*ix) {
                        this.section = section;
                    }
                    cx.notify();
                })
                .ok();
            })
    }

    fn render_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let tables = |parts: &[&Entity<KvTable>]| {
            v_flex()
                .px_3()
                .pb_3()
                .gap_4()
                .children(parts.iter().map(|t| (*t).clone()))
                .into_any_element()
        };
        match self.shown_section(cx) {
            Section::Headers => tables(&[&self.tables[0]]),
            Section::Vars => tables(&[&self.tables[1], &self.tables[2]]),
            Section::Auth => self.auth.clone().into_any_element(),
            Section::Script => self.scripts.clone().into_any_element(),
            Section::Tests if !self.has_spec => self.tests.clone().into_any_element(),
            Section::Tests => {
                let checks = self.session.read(cx).local().checks_responses();
                v_flex()
                    .child(
                        h_flex().px_3().pb_3().child(
                            div().debug_selector(|| "check-responses".to_owned()).child(
                                ui::switch("check-responses")
                                    .small()
                                    .checked(checks)
                                    .label("Check responses against the API spec")
                                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                                        this.set_checks_responses(*on, cx);
                                    })),
                            ),
                        ),
                    )
                    .child(self.tests.clone())
                    .into_any_element()
            }
            Section::Docs => self.docs.clone().into_any_element(),
            Section::Certificates => self
                .certificates
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            Section::Proxy => self
                .proxy
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            Section::Python => self
                .python
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            Section::Agents => self
                .agents
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
        }
    }
}

/// The height of the bar above the sections, the same as a request's URL
/// bar, so switching tabs doesn't move the sections.
const SETTINGS_BAR_HEIGHT: f32 = 48.0;

/// Settings compared on what is edited here. Scripts are not, and in
/// `.butter` collections they aren't even part of the file.
fn same_settings(a: &Defaults, b: &Defaults) -> bool {
    a.headers == b.headers
        && a.auth == b.auth
        && a.vars_pre_request == b.vars_pre_request
        && a.vars_post_response == b.vars_post_response
        && a.docs == b.docs
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        v_flex()
            .id("settings-view")
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &LeaveEditor, window, cx| {
                window.focus(&this.focus, cx);
            }))
            .on_action(cx.listener(|this, _: &RevertEditor, window, cx| {
                this.revert_editor(window, cx);
                window.focus(&this.focus, cx);
            }))
            .child(self.render_header(cx))
            .children(self.render_banner(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(self.render_sections(cx))
                    .child(
                        div()
                            .id("settings-section")
                            .flex_1()
                            .min_h_0()
                            .pt_2()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .max_w(px(SETTINGS_MAX_WIDTH))
                                    .child(self.render_section(cx)),
                            ),
                    ),
            )
    }
}

/// How wide the sections grow: a tab is as wide as the window, and
/// two-column tables any wider are hard to read across.
const SETTINGS_MAX_WIDTH: f32 = 960.0;

/// Settings' pre-request and post-response scripts, in both languages.
fn script_texts(defaults: &Defaults) -> ScriptTexts {
    ScriptTexts {
        pre: defaults.script_pre_request.clone(),
        post: defaults.script_post_response.clone(),
        python_pre: defaults.python.pre_request.clone(),
        python_post: defaults.python.post_response.clone(),
    }
}

fn set_script_texts(defaults: &mut Defaults, texts: ScriptTexts) {
    defaults.script_pre_request = texts.pre;
    defaults.script_post_response = texts.post;
    defaults.python.pre_request = texts.python_pre;
    defaults.python.post_response = texts.python_post;
}

#[cfg(test)]
mod tests {
    use super::*;
    use butter_core::model::Auth;

    #[test]
    fn scripts_arent_edits() {
        let a = Defaults {
            auth: Auth::Inherit,
            ..Defaults::default()
        };
        let b = Defaults {
            script_pre_request: Some("x".into()),
            ..a.clone()
        };
        assert!(same_settings(&a, &b));
        let c = Defaults {
            auth: Auth::None,
            ..a.clone()
        };
        assert!(!same_settings(&a, &c));
    }
}
