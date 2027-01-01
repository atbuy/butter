//! The main window's contents: the start screen, or an open collection.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use butter_core::collection::{Collection, Kind, Node};
use butter_core::git::{self, Repo};
use butter_core::known;
use butter_core::snippet::{self, Language};
use gpui::AppContext as _;
use gpui::BorrowAppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Axis, ClickEvent, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity,
    Window, div, px,
};
use gpui_base::{InteractiveElementExt as _, resize_handle};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use notify::Watcher as _;

use crate::actions::{
    self, CheckForUpdates, ChooseEnvironment, CloseTab, CollectionSettings, CompareEnvironments,
    CompareWithLast, ConvertCollection, CopyAsCurl, CopyAsFetch, CopyAsHttpie, CopyAsPython,
    CycleAppearance, EditEnvironments, ExportCollection, FocusSidebar, FocusUrl, GitHistory,
    GoBack, GoForward, ImportFile, NewCollection, NewExample, NewFolder, NewRequest, NextTab,
    OpenCollection, OpenExampleAsRequest, OpenSettings, PreviousTab, Quit, RemoveCollection,
    ReopenClosedTab, RunCollection, SaveAsExample, SaveRequest, SendRequest, SendSeveral,
    ShowAbout, ShowApiSpec, ShowAuth, ShowBody, ShowDocs, ShowGitPanel, ShowHeaders, ShowHistory,
    ShowMockServer, ShowParams, ShowPretty, ShowRaw, ShowRequests, ShowResponseHeaders, ShowScript,
    ShowTestResults, ShowTests, ShowTimeline, ShowVars, SwitchCollection, ToggleCopySecrets,
    ToggleCopyVariables, ToggleHistory, ToggleMockServer, ToggleSidebar,
};
use crate::agents_bar::{AgentsBar, AgentsEdge};
use crate::collection_switcher::{CollectionSwitcher, CollectionSwitcherEvent};
use crate::editor::{Editor, EditorEvent, TabView, confirm_unsaved};
use crate::env_editor::{EnvEditor, EnvEditorEvent};
use crate::env_switcher::EnvSwitcher;
use crate::example_view::Answered;
use crate::flight::Target;
use crate::history_list::{HistoryList, HistoryListEvent};
use crate::import_from::{ImportFrom, ImportFromEvent};
use crate::layout::Layout;
use crate::mock_server::{MockServer, MockServerEvent};
use crate::palette::Palette;
use crate::paths::display_path;
use crate::recent::Recent;
use crate::request_view::{RequestView, Section as RequestSection};
use crate::response_panel::View;
use crate::session::{Session, SessionEvent};
use crate::settings::{Appearance, Settings};
use crate::settings_dialog::{Change, Section, SettingsDialog, SettingsDialogEvent};
use crate::sidebar::{Sidebar, SidebarEvent};
use crate::theme;
use crate::together_view::TogetherView;
use crate::ui::{self, Inactive as _};
use crate::version_button::VersionButton;
use crate::vim_mode;
use crate::zoom::Zoom;

mod agents;
mod commands;

const HEADER_HEIGHT: f32 = 46.0;
const STATUS_HEIGHT: f32 = 28.0;
/// How long the sidebar's edge rests before its place is saved.
const LAYOUT_SAVE_DELAY: Duration = Duration::from_millis(300);

/// What is dragged at the sidebar's edge.
struct SidebarEdge;
/// How long to wait after a file changes before reading the collection
/// again, so a `git pull` touching many files causes one reload.
const RELOAD_DELAY: Duration = Duration::from_millis(150);
/// How long a collection may take to open before the window says so. Most
/// open sooner, and the start screen would only flash by.
const OPENING_DELAY: Duration = Duration::from_millis(150);

/// What the window shows.
enum Screen {
    Start,
    /// A collection is being read. The start screen shows it, once `slow`.
    Opening {
        path: PathBuf,
        slow: bool,
    },
    Collection(Box<Open>),
}

/// An open collection and what keeps it current.
struct Open {
    collection: Arc<Collection>,
    sidebar: Entity<Sidebar>,
    history: Entity<HistoryList>,
    /// Whether the sidebar shows the history rather than the requests.
    showing_history: bool,
    editor: Entity<Editor>,
    session: Entity<Session>,
    environments: Entity<EnvSwitcher>,
    collections: Entity<CollectionSwitcher>,
    /// The Environments dialog, while open.
    env_editor: Option<(Entity<EnvEditor>, Subscription)>,
    agents: Entity<AgentsBar>,
    /// The request just allowed or not on its page: what came of it is
    /// shown there next.
    follow: Option<Follow>,
    /// Reports changes to the collection's files; `None` if watching failed.
    _watcher: Option<notify::RecommendedWatcher>,
    _reloads: Task<()>,
    _subscriptions: [Subscription; 10],
    /// Counts reloads, so a slow one that finishes after a newer one is
    /// ignored.
    reload_generation: u64,
    /// The repository the collection is in, once found; `None` without
    /// `git` or outside a repository.
    git: Option<GitState>,
    /// Counts Git status reads, as `reload_generation` does reloads.
    git_generation: u64,
}

/// An answer given on the page of an agent's request.
struct Follow {
    agent: String,
    path: String,
    since: u64,
}

/// What Git says about the open collection, and what keeps it current.
struct GitState {
    repo: Repo,
    /// The last status read, unless reading it failed.
    status: Option<Arc<git::Status>>,
    /// Reports changes to the repository's own files, such as a commit or
    /// a branch switch made in a terminal.
    _watcher: Option<notify::RecommendedWatcher>,
    _refreshes: Task<()>,
}

pub struct Workspace {
    screen: Screen,
    settings: Settings,
    recent: Recent,
    sidebar_open: bool,
    layout: Layout,
    /// Saves the layout once the dragging pauses.
    layout_save: Option<Task<()>>,
    /// A problem to show until dismissed, such as a collection that failed
    /// to open.
    /// Counts opens, so a slow open that finishes after a newer one is ignored.
    open_generation: u64,
    /// The Settings dialog, while open.
    settings_dialog: Option<(Entity<SettingsDialog>, Subscription)>,
    /// The command palette opened last. Weak, so its lists go when it closes.
    palette: Option<(WeakEntity<Palette>, Subscription)>,
    /// Butter's version, in the corner of every screen.
    version: Entity<VersionButton>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    /// Opens the collection holding `open`, or else the one used last.
    pub fn new(
        settings: Settings,
        notice: Option<String>,
        open: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        theme::apply(settings.appearance, window, cx);
        crate::copy_code::init(settings.copy_fills_variables, cx);
        crate::motion::init(settings.motion, cx);
        crate::agents::load(cx);
        crate::updates::init(settings.check_for_updates, cx);
        if let Some(notice) = notice {
            // Shown until closed: the app is still starting up.
            crate::toast::show(
                crate::toast::Toast::error("Some settings couldn't be used").detail(notice),
                cx,
            );
        }
        // Tests don't start the servers installed on the machine they run on.
        if !cfg!(test) {
            crate::language_server::set_enabled(settings.language_servers);
        }
        let follow_desktop = cx.observe_window_appearance(window, |this, window, cx| {
            if this.settings.appearance == Appearance::System {
                theme::apply(Appearance::System, window, cx);
            }
        });
        let focus_lost = cx.on_focus_lost(window, Self::restore_focus);
        window.set_zoom(settings.zoom.factor(), cx);
        cx.set_global(settings.zoom);
        let mut this = Self {
            screen: Screen::Start,
            settings,
            recent: Recent::load(),
            sidebar_open: true,
            layout: Layout::load(),
            layout_save: None,
            open_generation: 0,
            settings_dialog: None,
            palette: None,
            version: cx.new(|cx| VersionButton::new(window, cx)),
            focus,
            _subscriptions: vec![
                follow_desktop,
                focus_lost,
                vim_mode::observe(cx),
                // The bar comes and goes with them.
                cx.observe_global::<crate::agents::State>(|_, cx| cx.notify()),
                cx.observe_global_in::<Zoom>(window, Self::follow_zoom),
            ],
        };
        let open = open.or_else(|| this.recent.last().map(Path::to_owned));
        if let Some(path) = open {
            this.open(path, window, cx);
        }
        this
    }

    /// Keeps the shortcuts working when what had the focus is gone, such as a
    /// hidden sidebar or a closed tab: keys reach the workspace only from
    /// something in it. The focus goes to the closest thing around it that is
    /// still there, or else to the tab shown.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let around = window
            .focus_lost_restore_target(cx)
            .filter(|around| self.focus.contains(around, window));
        let around = match around {
            Some(around) => around,
            // It was in a dialog that is still there.
            None if window.has_active_dialog(cx) => return,
            // A dialog gave the focus back to something gone since, such as
            // the sidebar that a command in the palette hid.
            None => self.focus.clone(),
        };
        let shown = match &self.screen {
            Screen::Collection(open) => open
                .editor
                .read(cx)
                .active_tab()
                .map(|tab| tab.focus_handle(cx)),
            _ => None,
        };
        let focus = shown
            .filter(|shown| around == self.focus && shown.is_rendered(window))
            .unwrap_or(around);
        window.focus(&focus, cx);
    }

    #[cfg(test)]
    pub fn session(&self) -> Option<Entity<Session>> {
        match &self.screen {
            Screen::Collection(open) => Some(open.session.clone()),
            _ => None,
        }
    }

    /// Opens the collection holding `path` (the collection folder itself, a
    /// folder inside it, or one of its files), reading it off the UI thread.
    /// Asks about unsaved edits first, as opening replaces the collection.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.unsaved(cx);
        let this = cx.entity().downgrade();
        let later = path.clone();
        let go_now = may_close(unsaved, window, cx, move |window, cx| {
            this.update(cx, |this, cx| this.open_now(later.clone(), window, cx))
                .ok();
        });
        if go_now {
            self.open_now(path, window, cx);
        }
    }

    fn open_now(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_generation += 1;
        let generation = self.open_generation;
        self.screen = Screen::Opening {
            path: path.clone(),
            slow: false,
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OPENING_DELAY).await;
            this.update(cx, |this, cx| {
                if this.open_generation == generation
                    && let Screen::Opening { slow, .. } = &mut this.screen
                {
                    *slow = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let target = path.clone();
            let result = cx
                .background_spawn(async move { read_collection(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.open_generation == generation {
                    this.opened(result, window, cx);
                    this.show_file(&target, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Keeps the collection among the recent ones.
    fn remember(&mut self, collection: &Collection) {
        self.recent.add(&collection.root, &collection.name);
        if let Err(err) = self.recent.save() {
            log::warn!("can't save the recent collections: {err}");
        }
        // For the command line, where `@name` stands for the folder.
        if let Some(state) = crate::paths::state_dir()
            && let Err(err) = known::remember(&state, &collection.root, &collection.name)
        {
            log::warn!("can't save the known collections: {err}");
        }
    }

    /// The mock server's row shows whether it runs.
    fn on_mock_server_changed(&mut self, server: &Entity<MockServer>, cx: &mut Context<Self>) {
        if let Screen::Collection(open) = &self.screen {
            let runs = server.read(cx).is_running();
            open.sidebar
                .update(cx, |sidebar, cx| sidebar.set_mock_runs(runs, cx));
        }
    }

    fn opened(
        &mut self,
        result: Result<Collection, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(collection) => {
                self.remember(&collection);
                window.set_window_title(&format!("{} — Butter", collection.name));
                let collection = Arc::new(collection);
                let sidebar = cx.new(|cx| Sidebar::new(Arc::clone(&collection), cx));
                let environment = self.recent.environment(&collection.root);
                let keep_history = self.settings.keep_history;
                let session = cx.new(|cx| {
                    let mut session = Session::new(Arc::clone(&collection), environment);
                    session.set_recording(keep_history);
                    session.look_for_specs(cx);
                    if let Some(base) = crate::paths::state_dir() {
                        let store = butter_core::history::Store::for_collection(
                            &base.join("history"),
                            &collection.root,
                            butter_core::history::Limits::default(),
                        );
                        session.keep_history(store, cx);
                    }
                    session
                });
                let history = cx.new(|cx| HistoryList::new(session.clone(), window, cx));
                let collections = cx.new(|cx| {
                    let recent = self.recent.collections().to_vec();
                    CollectionSwitcher::new(session.clone(), recent, cx)
                });
                let agents = cx.new(|cx| AgentsBar::new(session.clone(), self.layout.agents(), cx));
                let mode = self.settings.tab_mode;
                let editor =
                    cx.new(|cx| Editor::new(Arc::clone(&collection), session.clone(), mode, cx));
                let mock_server = editor.read(cx).mock_server().clone();
                let environments =
                    cx.new(|cx| EnvSwitcher::new(session.clone(), mock_server.clone(), cx));
                let subscriptions = [
                    cx.subscribe_in(&sidebar, window, Self::on_sidebar_event),
                    cx.subscribe_in(&editor, window, Self::on_editor_event),
                    cx.subscribe(&session, |this, session, event, cx| {
                        this.on_session_event(&session, event, cx);
                    }),
                    cx.observe(&session, |this, session, cx| {
                        if let Screen::Collection(open) = &this.screen
                            && let Some(specs) = session.read(cx).specs().map(<[_]>::to_vec)
                        {
                            open.sidebar
                                .update(cx, |sidebar, cx| sidebar.set_specs(&specs, cx));
                        }
                    }),
                    cx.observe(&mock_server, |this, server, cx| {
                        this.on_mock_server_changed(&server, cx);
                    }),
                    cx.subscribe_in(&mock_server, window, |this, _, event, window, cx| {
                        let MockServerEvent::CannotSend = event;
                        // It says why, and offers another port.
                        this.with_editor(cx, |editor, cx| editor.open_mock(window, cx));
                    }),
                    // An API spec outside the collection isn't watched.
                    cx.observe_window_activation(window, |this, window, cx| {
                        if window.is_window_active()
                            && let Screen::Collection(open) = &this.screen
                        {
                            open.session.update(cx, Session::look_for_specs);
                        }
                    }),
                    cx.subscribe_in(&history, window, Self::on_history_event),
                    cx.subscribe_in(&agents, window, Self::on_agents_event),
                    cx.subscribe_in(&collections, window, |this, _, event, window, cx| {
                        let CollectionSwitcherEvent::Open(path) = event;
                        this.open(path.clone(), window, cx);
                    }),
                ];
                let (watcher, reloads) = Self::watch(&collection.root, window, cx);
                sidebar.update(cx, |sidebar, cx| {
                    window.focus(&sidebar.focus_handle(cx), cx);
                });
                self.screen = Screen::Collection(Box::new(Open {
                    collection,
                    sidebar,
                    history,
                    showing_history: false,
                    editor,
                    session,
                    environments,
                    collections,
                    env_editor: None,
                    agents,
                    follow: None,
                    _watcher: watcher,
                    _reloads: reloads,
                    _subscriptions: subscriptions,
                    reload_generation: 0,
                    git: None,
                    git_generation: 0,
                }));
                self.refresh_git(window, cx);
            }
            Err(message) => {
                self.show_start(window);
                crate::toast::show(crate::toast::Toast::error_message(&message), cx);
            }
        }
        cx.notify();
    }

    /// When the collection was opened from one of its requests, shows it.
    fn show_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let Some(relative) = path.canonicalize().ok().and_then(|p| {
            Some(
                p.strip_prefix(open.collection.root.canonicalize().ok()?)
                    .ok()?
                    .to_owned(),
            )
        }) else {
            return;
        };
        if path.is_file() {
            open.editor
                .update(cx, |editor, cx| editor.open(&relative, true, window, cx));
        }
    }

    /// Watches the collection folder and reloads when files change, such as
    /// after a `git pull` or an edit in another program.
    fn watch(
        root: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<notify::RecommendedWatcher>, Task<()>) {
        // Headless tests change files and reload on purpose: a watcher's own
        // thread would wake their deterministic scheduler from outside.
        if cfg!(test) {
            return (None, Task::ready(()));
        }
        let (tx, rx) = async_channel::unbounded::<()>();
        let base = root.to_path_buf();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                return;
            };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            if event.paths.iter().any(|p| affects_collection(&base, p)) {
                let _ = tx.try_send(());
            }
        })
        .and_then(|mut watcher| {
            watcher.watch(root, notify::RecursiveMode::Recursive)?;
            Ok(watcher)
        });
        let watcher = match watcher {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                log::warn!("can't watch {} for changes: {err}", root.display());
                None
            }
        };
        let reloads = cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                cx.background_executor().timer(RELOAD_DELAY).await;
                while rx.try_recv().is_ok() {}
                if this.update_in(cx, Self::reload).is_err() {
                    break;
                }
            }
        });
        (watcher, reloads)
    }

    /// Reads the open collection again, off the UI thread.
    pub(crate) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        open.reload_generation += 1;
        let generation = open.reload_generation;
        let root = open.collection.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { Collection::open(&root) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Screen::Collection(open) = &mut this.screen else {
                    return;
                };
                if open.reload_generation != generation {
                    return;
                }
                match result {
                    Ok(collection) => {
                        let collection = Arc::new(collection);
                        if collection.name != open.collection.name {
                            window.set_window_title(&format!("{} — Butter", collection.name));
                        }
                        open.collection = Arc::clone(&collection);
                        open.sidebar.update(cx, |sidebar, cx| {
                            sidebar.set_collection(Arc::clone(&collection), window, cx);
                        });
                        open.session.update(cx, |session, cx| {
                            session.set_collection(Arc::clone(&collection), cx);
                        });
                        if let Some((env_editor, _)) = &open.env_editor {
                            env_editor.update(cx, |editor, cx| {
                                editor.set_collection(Arc::clone(&collection), window, cx);
                            });
                        }
                        open.editor.update(cx, |editor, cx| {
                            editor.set_collection(collection, window, cx);
                        });
                        this.refresh_git(window, cx);
                    }
                    Err(err) => {
                        crate::toast::show(
                            crate::toast::Toast::error_message(format!(
                                "Couldn't read the collection again: {err}"
                            )),
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads what Git says about the collection again, off the UI thread:
    /// after it was opened or read again, and when the repository changes.
    /// Looks for the repository first while none is known, so one made
    /// since is found.
    fn refresh_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        open.git_generation += 1;
        let generation = open.git_generation;
        let root = open.collection.root.clone();
        let known = open.git.as_ref().map(|g| g.repo.clone());
        cx.spawn_in(window, async move |this, cx| {
            let found = known.is_none();
            let result = cx
                .background_spawn(async move {
                    let repo = known.or_else(|| Repo::discover(&root))?;
                    let status = repo.status();
                    Some((repo, status))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Screen::Collection(open) = &mut this.screen else {
                    return;
                };
                if open.git_generation != generation {
                    return;
                }
                let Some((repo, status)) = result else {
                    return;
                };
                let status = match status {
                    Ok(status) => Some(Arc::new(status)),
                    Err(err) => {
                        log::warn!("can't read the Git status: {err}");
                        None
                    }
                };
                if found {
                    let (watcher, refreshes) = Self::watch_git(&repo, window, cx);
                    open.git = Some(GitState {
                        repo,
                        status: None,
                        _watcher: watcher,
                        _refreshes: refreshes,
                    });
                }
                let Some(git) = &mut open.git else {
                    return;
                };
                if git.status != status {
                    git.status.clone_from(&status);
                    if let Some(status) = &status {
                        open.editor
                            .update(cx, |editor, cx| editor.set_git_status(status, window, cx));
                    }
                    open.sidebar
                        .update(cx, |sidebar, cx| sidebar.set_git_status(status, cx));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Watches the repository's own files, so a commit, a checkout or a
    /// pull made outside the app shows at once. Git's lock files come and
    /// go during every command and are left out.
    fn watch_git(
        repo: &Repo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<notify::RecommendedWatcher>, Task<()>) {
        if cfg!(test) {
            return (None, Task::ready(()));
        }
        let (tx, rx) = async_channel::unbounded::<()>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                return;
            };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            if event
                .paths
                .iter()
                .any(|p| p.extension().is_none_or(|e| e != "lock"))
            {
                let _ = tx.try_send(());
            }
        })
        .and_then(|mut watcher| {
            watcher.watch(&repo.git_dir, notify::RecursiveMode::NonRecursive)?;
            if repo.common_dir != repo.git_dir {
                watcher.watch(&repo.common_dir, notify::RecursiveMode::NonRecursive)?;
            }
            let refs = repo.common_dir.join("refs");
            if refs.is_dir() {
                watcher.watch(&refs, notify::RecursiveMode::Recursive)?;
            }
            Ok(watcher)
        });
        let watcher = match watcher {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                log::warn!("can't watch {} for changes: {err}", repo.git_dir.display());
                None
            }
        };
        let refreshes = cx.spawn_in(window, async move |this, cx| {
            while rx.recv().await.is_ok() {
                cx.background_executor().timer(RELOAD_DELAY).await;
                while rx.try_recv().is_ok() {}
                let updated = this.update_in(cx, |this, window, cx| {
                    this.refresh_git(window, cx);
                    if let Screen::Collection(open) = &this.screen {
                        open.editor
                            .update(cx, |editor, cx| editor.refresh_git_histories(cx));
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        (watcher, refreshes)
    }

    /// Opens the Git panel, when the collection is in a repository.
    fn git_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let Some(git) = &open.git else {
            crate::toast::show(
                crate::toast::Toast::info("This collection isn't in a Git repository"),
                cx,
            );
            cx.notify();
            return;
        };
        let repo = git.repo.clone();
        let status = git.status.clone().unwrap_or_default();
        open.editor.update(cx, |editor, cx| {
            editor.open_git_panel(repo, status, window, cx);
        });
        self.refresh_git(window, cx);
    }

    /// Shows the API spec of the request or folder shown, or else the first
    /// there is. Without any, the collection's is where one is added.
    fn on_show_api_spec(&mut self, _: &ShowApiSpec, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let session = open.session.read(cx);
        let shown = open.editor.read(cx).shown_in_tree(cx).unwrap_or_default();
        let place = session
            .spec_for(&shown)
            .or_else(|| session.specs()?.first());
        let dir = place.map_or_else(PathBuf::new, |place| place.dir.clone());
        self.with_editor(cx, |editor, cx| editor.open_spec(&dir, None, window, cx));
    }

    /// Starts the mock server and shows it, as the address is there, or
    /// stops it.
    fn on_toggle_mock_server(
        &mut self,
        _: &ToggleMockServer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_editor(cx, |editor, cx| {
            let server = editor.mock_server().clone();
            if !server.read(cx).is_on() {
                editor.open_mock(window, cx);
            }
            server.update(cx, MockServer::toggle);
        });
    }

    /// Shows the Git history of the request at `path`, or of the request in
    /// the active tab.
    fn git_history(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let Some(git) = &open.git else {
            return;
        };
        let repo = git.repo.clone();
        let path = path.or_else(|| {
            let editor = open.editor.read(cx);
            Some(editor.active_view()?.read(cx).path().to_owned())
        });
        if let Some(path) = path {
            open.editor.update(cx, |editor, cx| {
                editor.open_git_history(repo, &path, window, cx);
            });
        }
    }

    fn on_sidebar_event(
        &mut self,
        _: &Entity<Sidebar>,
        event: &SidebarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SidebarEvent::Changed => self.reload(window, cx),
            SidebarEvent::Notice(message) => {
                crate::toast::show(crate::toast::Toast::error_message(message), cx);
                cx.notify();
            }
            SidebarEvent::Open { path, keep } => {
                self.with_editor(cx, |editor, cx| editor.open(path, *keep, window, cx));
            }
            SidebarEvent::Moved { old, new } => {
                if let Screen::Collection(open) = &self.screen {
                    open.session
                        .update(cx, |s, cx| s.request_moved(old, Some(new), cx));
                }
                self.with_editor(cx, |editor, cx| editor.moved(old, new, cx));
            }
            SidebarEvent::Deleted(path) => {
                if let Screen::Collection(open) = &self.screen {
                    open.session
                        .update(cx, |s, cx| s.request_moved(path, None, cx));
                }
                self.with_editor(cx, |editor, cx| editor.deleted(path, cx));
            }
            SidebarEvent::OpenMock => {
                self.with_editor(cx, |editor, cx| editor.open_mock(window, cx));
            }
            SidebarEvent::OpenSpec(dir) => {
                self.with_editor(cx, |editor, cx| editor.open_spec(dir, None, window, cx));
            }
            SidebarEvent::OpenSettings(dir) => {
                self.with_editor(cx, |editor, cx| editor.open_settings(dir, window, cx));
            }
            SidebarEvent::Export(path) => self.export(Some(path.clone()), window, cx),
            SidebarEvent::Run(path) => {
                self.with_editor(cx, |editor, cx| {
                    editor.open_runner(path, window, cx);
                });
            }
            SidebarEvent::SendTogether(paths) => {
                self.with_editor(cx, |editor, cx| {
                    let group = paths.iter().map(|p| Target::new(p.clone(), 1)).collect();
                    editor.request_send_together(group, None, window, cx);
                });
            }
            SidebarEvent::SendSeveral(path) => {
                self.with_editor(cx, |editor, cx| editor.ask_how_many(path, window, cx));
            }
            SidebarEvent::CompareEnvironments(path) => {
                self.with_editor(cx, |editor, cx| {
                    editor.ask_which_environments(path, window, cx);
                });
            }
            SidebarEvent::NewExample(path) => self.new_example(path, window, cx),
            SidebarEvent::OpenExampleAsRequest(path) => {
                self.with_editor(cx, |editor, cx| {
                    editor.open_example_as_request(path, window, cx);
                });
            }
            SidebarEvent::ExamplesChanged(request, change) => {
                self.with_editor(cx, |editor, cx| {
                    editor.examples_changed(request, *change, cx);
                });
            }
            SidebarEvent::GitHistory(path) => self.git_history(Some(path.clone()), window, cx),
            SidebarEvent::CopyAs { path, language } => {
                self.copy_as(*language, Some(path.clone()), window, cx);
            }
        }
    }

    fn on_history_event(
        &mut self,
        _: &Entity<HistoryList>,
        event: &HistoryListEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HistoryListEvent::Open(id) => {
                self.with_editor(cx, |editor, cx| editor.open_history(id, window, cx));
            }
            HistoryListEvent::OpenRun(id) => {
                self.with_editor(cx, |editor, cx| editor.open_past_run(id, window, cx));
            }
            HistoryListEvent::Restore(id) => self.restore(id.clone(), window, cx),
        }
    }

    /// Reads a sent request from the history and puts it back in its
    /// editor.
    fn restore(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let Some(store) = open.session.read(cx).history_store().cloned() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let entry = cx.background_spawn(async move { store.load(&id) }).await;
            this.update_in(cx, |this, window, cx| {
                let restored = entry.map_err(|e| e.to_string()).and_then(|entry| {
                    let path = PathBuf::from(&entry.summary.path);
                    entry.request().map(|request| (path, request))
                });
                match restored {
                    Ok((path, request)) => this.with_editor(cx, |editor, cx| {
                        editor.restore(&path, request, window, cx);
                    }),
                    Err(err) => {
                        crate::toast::show(
                            crate::toast::Toast::error(
                                "Couldn't read the request from the history",
                            )
                            .detail(err.clone()),
                            cx,
                        );
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows the requests or the history in the sidebar, with the focus in
    /// it.
    fn show_history(&mut self, history: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        open.showing_history = history;
        self.sidebar_open = true;
        if history {
            open.history
                .update(cx, |list, cx| list.focus_list(window, cx));
        } else {
            let focus = open.sidebar.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn on_show_history(&mut self, _: &ShowHistory, window: &mut Window, cx: &mut Context<Self>) {
        self.show_history(true, window, cx);
    }

    fn on_show_requests(&mut self, _: &ShowRequests, window: &mut Window, cx: &mut Context<Self>) {
        self.show_history(false, window, cx);
    }

    fn on_toggle_history(
        &mut self,
        _: &ToggleHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let showing = match &self.screen {
            Screen::Collection(open) => open.showing_history && self.sidebar_open,
            _ => return,
        };
        self.show_history(!showing, window, cx);
    }

    fn on_editor_event(
        &mut self,
        _: &Entity<Editor>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Shown(Some(path)) => {
                if let Screen::Collection(open) = &self.screen {
                    open.sidebar
                        .update(cx, |sidebar, cx| sidebar.show(path, cx));
                }
            }
            EditorEvent::Shown(None) => {}
            EditorEvent::Notice(message) => {
                crate::toast::show(crate::toast::Toast::error_message(message), cx);
                cx.notify();
            }
            EditorEvent::ExampleSaved(path) => {
                if let Screen::Collection(open) = &self.screen {
                    open.sidebar
                        .update(cx, |sidebar, cx| sidebar.show_example(path, cx));
                }
                self.reload(window, cx);
            }
            EditorEvent::Agent(event) => self.on_agent_view(event, window, cx),
            EditorEvent::FilesChanged => self.reload(window, cx),
            EditorEvent::GitChanged => {
                self.refresh_git(window, cx);
                if let Screen::Collection(open) = &self.screen {
                    open.editor
                        .update(cx, |editor, cx| editor.refresh_git_histories(cx));
                }
            }
        }
    }

    /// Runs `f` on the open collection's editor, if there is one.
    /// Starts the run shown, or opens the collection's runner.
    fn run_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| {
            if let Some(view) = editor.active_runner().cloned() {
                view.update(cx, |view, cx| {
                    if !view.is_running() {
                        view.request_start(window, cx);
                    }
                });
            } else {
                editor.open_runner(Path::new(""), window, cx);
            }
        });
    }

    fn with_editor(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Editor, &mut Context<Editor>),
    ) {
        if let Screen::Collection(open) = &self.screen {
            open.editor.update(cx, f);
        }
    }

    fn on_focus_sidebar(&mut self, _: &FocusSidebar, window: &mut Window, cx: &mut Context<Self>) {
        self.show_history(false, window, cx);
    }

    /// The commands that show a section of the shown request or a view of
    /// its response.
    fn view_actions<E: gpui::InteractiveElement>(root: E, cx: &Context<Self>) -> E {
        root.on_action(cx.listener(|this, _: &ShowParams, _, cx| {
            this.show_section(RequestSection::Params, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowBody, _, cx| {
            this.show_section(RequestSection::Body, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowHeaders, _, cx| {
            this.show_section(RequestSection::Headers, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowAuth, _, cx| {
            this.show_section(RequestSection::Auth, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowVars, _, cx| {
            this.show_section(RequestSection::Vars, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowScript, _, cx| {
            this.show_section(RequestSection::Script, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowTests, _, cx| {
            this.show_section(RequestSection::Tests, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowDocs, _, cx| {
            this.show_section(RequestSection::Docs, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowPretty, _, cx| {
            this.show_response(View::Pretty, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowRaw, _, cx| {
            this.show_response(View::Raw, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowResponseHeaders, _, cx| {
            this.show_response(View::Headers, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowTestResults, _, cx| {
            this.show_response(View::Tests, cx);
        }))
        .on_action(cx.listener(|this, _: &ShowTimeline, _, cx| {
            this.show_response(View::Timeline, cx);
        }))
    }

    /// Shows a section of the shown request, or of the folder or collection
    /// settings shown, when they have it.
    fn show_section(&mut self, section: RequestSection, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let editor = open.editor.read(cx);
        if let Some(view) = editor.active_view().cloned() {
            view.update(cx, |view, cx| view.show_section(section, cx));
        } else if let Some(example) = editor.active_example().cloned() {
            example.update(cx, |view, cx| view.show_labelled(section.label(), cx));
        } else if let Some(settings) = editor.active_settings().cloned() {
            settings.update(cx, |settings, cx| {
                settings.show_labelled(section.label(), cx);
            });
        }
    }

    /// Shows a view of the shown request's response.
    fn show_response(&mut self, view: View, cx: &mut Context<Self>) {
        if let Screen::Collection(open) = &self.screen
            && let Some(example) = open.editor.read(cx).active_example().cloned()
        {
            let part = match view {
                View::Pretty | View::Raw => Answered::Body,
                View::Headers => Answered::Headers,
                View::Tests | View::Timeline => return,
            };
            example.update(cx, |view, cx| view.show_answered(part, cx));
            return;
        }
        if let Screen::Collection(open) = &self.screen
            && let Some(request) = open.editor.read(cx).active_view().cloned()
        {
            let response = request.read(cx).response();
            response.update(cx, |response, cx| response.show(view, cx));
        }
    }

    fn on_focus_url(&mut self, _: &FocusUrl, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_view().cloned()
        {
            view.update(cx, |view, cx| view.focus_url(window, cx));
        }
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_example().cloned()
        {
            view.update(cx, |view, cx| view.focus_url(window, cx));
        }
    }

    /// Keeps the response shown as an example of its request.
    fn on_save_as_example(
        &mut self,
        _: &SaveAsExample,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_view().cloned()
        {
            view.update(cx, |view, cx| view.save_as_example(window, cx));
        }
    }

    /// Writes an example of the request shown, or of the one the example
    /// shown is of.
    fn on_new_example(&mut self, _: &NewExample, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let editor = open.editor.read(cx);
        let request = editor.active_request(cx).or_else(|| {
            let example = editor.active_example()?.read(cx);
            Some(example.request_path().to_owned())
        });
        if let Some(request) = request {
            self.new_example(&request, window, cx);
        }
    }

    /// Asks for what a new example of the request at `path` is, then makes
    /// it and shows it.
    fn new_example(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let Some(butter_core::collection::Node::Request(entry)) = open.collection.find(path) else {
            return;
        };
        let (sidebar, path) = (open.sidebar.downgrade(), path.to_owned());
        crate::example_dialogs::new(entry.request.clone(), window, cx, move |example, _, cx| {
            let path = path.clone();
            sidebar
                .update(cx, |sidebar, cx| sidebar.add_example(path, example, cx))
                .ok();
        });
    }

    fn on_open_example(
        &mut self,
        _: &OpenExampleAsRequest,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_example().cloned()
        {
            view.update(cx, |view, cx| view.open_as_request(cx));
        }
    }

    /// Sends the shown request, or the requests whose results are shown,
    /// wherever the focus is.
    fn on_send(&mut self, _: &SendRequest, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_results().cloned()
        {
            view.update(cx, TogetherView::send_again);
            return;
        }
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_view().cloned()
        {
            view.update(cx, |view, cx| view.request_send(window, cx));
        }
    }

    /// Sends the shown request, or the one whose results are shown, several
    /// times.
    fn on_send_several(&mut self, _: &SendSeveral, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| {
            if let Some(path) = editor.active_request(cx) {
                editor.ask_how_many(&path, window, cx);
            }
        });
    }

    /// Compares the shown request, or the one whose results are shown, in
    /// two environments.
    fn on_compare_environments(
        &mut self,
        _: &CompareEnvironments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_editor(cx, |editor, cx| {
            if let Some(path) = editor.active_request(cx) {
                editor.ask_which_environments(&path, window, cx);
            }
        });
    }

    fn on_compare_with_last(
        &mut self,
        _: &CompareWithLast,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_view().cloned()
        {
            view.update(cx, RequestView::compare_with_last);
        }
    }

    fn on_save(&mut self, _: &SaveRequest, _: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, super::editor::Editor::save_active);
    }

    fn on_close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| editor.close_active(window, cx));
    }

    fn on_next_tab(&mut self, _: &NextTab, _: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, super::editor::Editor::next_tab);
    }

    fn on_previous_tab(&mut self, _: &PreviousTab, _: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, super::editor::Editor::previous_tab);
    }

    fn on_reopen(&mut self, _: &ReopenClosedTab, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| editor.reopen_closed(window, cx));
    }

    fn on_back(&mut self, _: &GoBack, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| editor.go_back(window, cx));
    }

    fn on_forward(&mut self, _: &GoForward, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| editor.go_forward(window, cx));
    }

    /// Requests and settings with unsaved edits.
    pub fn unsaved(&self, cx: &App) -> Vec<TabView> {
        match &self.screen {
            Screen::Collection(open) => open.editor.read(cx).dirty(cx),
            _ => Vec::new(),
        }
    }

    fn on_quit(&mut self, _: &Quit, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.unsaved(cx);
        if may_close(unsaved, window, cx, |_, cx| cx.quit()) {
            cx.quit();
        }
    }

    /// Starts Butter again, with the same collection, after asking about
    /// unsaved edits.
    fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = match &self.screen {
            Screen::Collection(open) => Some(open.collection.root.clone()),
            _ => None,
        };
        let again = root.clone();
        if may_close(self.unsaved(cx), window, cx, move |_, cx| {
            crate::updates::restart(again.as_deref(), cx);
        }) {
            crate::updates::restart(root.as_deref(), cx);
        }
    }

    fn on_new_request(&mut self, _: &NewRequest, _: &mut Window, cx: &mut Context<Self>) {
        self.new_item(Kind::Request, cx);
    }

    fn on_new_folder(&mut self, _: &NewFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.new_item(Kind::Folder, cx);
    }

    fn new_item(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if let Screen::Collection(open) = &mut self.screen {
            self.sidebar_open = true;
            open.showing_history = false;
            open.sidebar
                .update(cx, |sidebar, cx| sidebar.new_item(kind, cx));
            cx.notify();
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "action handlers are methods of the view"
    )]
    fn on_open(&mut self, _: &OpenCollection, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match picked.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                // Cancelled, or the picker went away.
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(err)) => {
                    cx.update(|_, cx| {
                        crate::toast::show(
                            crate::toast::Toast::error("Couldn't show the folder picker")
                                .detail(err.to_string()),
                            cx,
                        );
                    })
                    .ok();
                    None
                }
            };
            if let Some(path) = picked {
                this.update_in(cx, |this, window, cx| this.open(path, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    #[allow(
        clippy::unused_self,
        reason = "action handlers are methods of the view"
    )]
    fn on_import(&mut self, _: &ImportFile, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_what_to_import(window, cx);
    }

    /// Shows the first step of an import: files, or an address.
    pub fn ask_what_to_import(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ImportFrom> {
        let job = match &self.screen {
            Screen::Collection(open) => {
                let session = open.session.read(cx);
                Some(session.job(Path::new(""), butter_core::model::Request::default()))
            }
            _ => None,
        };
        let this = cx.entity().downgrade();
        crate::import_from::open_dialog(job, window, cx, move |chosen, window, cx| {
            this.update(cx, |this, cx| match chosen {
                ImportFromEvent::Files(paths) => this.import(paths.clone(), window, cx),
                ImportFromEvent::Loaded(loaded) => {
                    let destination = this.import_destination(cx);
                    Self::show_import((**loaded).clone(), destination, window, cx);
                }
            })
            .ok();
        })
    }

    /// Files or a folder dropped on the window: a folder opens as a
    /// collection, files are imported together.
    fn on_drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dir) = paths.paths().iter().find(|p| p.is_dir()) {
            self.open(dir.clone(), window, cx);
        } else if !paths.paths().is_empty() {
            self.import(paths.paths().to_vec(), window, cx);
        }
    }

    /// Reads `paths` and shows the Import dialog for them: into the folder
    /// selected in the open collection, or a new collection.
    pub fn import(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let destination = self.import_destination(cx);
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx
                .background_spawn(async move { crate::import_dialog::load(&paths) })
                .await;
            this.update_in(cx, |_, window, cx| match loaded {
                Err(message) => {
                    crate::toast::show(crate::toast::Toast::error_message(&message), cx);
                }
                Ok(loaded) => Self::show_import(loaded, destination, window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn import_destination(&self, cx: &App) -> crate::import_dialog::Destination {
        match &self.screen {
            Screen::Collection(open) => crate::import_dialog::Destination::Into {
                root: open.collection.root.clone(),
                dir: open.sidebar.read(cx).target_dir(),
                name: open.collection.name.clone(),
                format: open.collection.format,
            },
            Screen::Start | Screen::Opening { .. } => {
                let recent = self.recent.collections().first().map(|c| c.path.clone());
                crate::import_dialog::Destination::New {
                    location: crate::new_collection::NewCollection::default_location(
                        recent.as_deref(),
                    ),
                }
            }
        }
    }

    fn show_import(
        loaded: crate::import_dialog::Loaded,
        destination: crate::import_dialog::Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        crate::import_dialog::open_dialog(loaded, destination, window, cx, {
            move |done, window, cx| {
                this.update(cx, |this, cx| this.imported(&done, window, cx))
                    .ok();
            }
        });
    }

    /// Shows what an import made: a new collection opens, an open one is
    /// read again; a single request opens in a tab.
    fn imported(
        &mut self,
        done: &crate::import_dialog::Finished,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if done.new {
            let path = done.show.clone().unwrap_or_else(|| done.root.clone());
            self.open(path, window, cx);
            return;
        }
        self.reload(window, cx);
        if let Some(show) = &done.show {
            self.show_file(show, window, cx);
        }
    }

    fn on_new_collection(
        &mut self,
        _: &NewCollection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let recent = self.recent.collections().first().map(|c| c.path.clone());
        let location = crate::new_collection::NewCollection::default_location(recent.as_deref());
        let this = cx.entity().downgrade();
        crate::new_collection::open_dialog(location, window, cx, move |folder, window, cx| {
            this.update(cx, |this, cx| this.open(folder, window, cx))
                .ok();
        });
    }

    fn on_remove_collection(
        &mut self,
        _: &RemoveCollection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Screen::Collection(open) = &self.screen {
            let (root, name) = (open.collection.root.clone(), open.collection.name.clone());
            Self::ask_to_remove(root, &name, window, cx);
        }
    }

    /// Asks whether to take a collection out of the list, and does so.
    fn ask_to_remove(path: PathBuf, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let folder = path.clone();
        crate::remove_dialog::open_dialog(&folder, name, window, cx, move |window, cx| {
            this.update(cx, |this, cx| this.remove(&path, window, cx))
                .ok();
        });
    }

    /// Takes a collection out of the list. If it is the open one, that asks
    /// about unsaved edits first, and another one opens in its place.
    fn remove(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let is_open =
            matches!(&self.screen, Screen::Collection(open) if open.collection.root == path);
        if !is_open {
            self.forget(path, cx);
            return;
        }
        let unsaved = self.unsaved(cx);
        let this = cx.entity().downgrade();
        let later = path.to_owned();
        let go_now = may_close(unsaved, window, cx, move |window, cx| {
            this.update(cx, |this, cx| this.remove_open(&later, window, cx))
                .ok();
        });
        if go_now {
            self.remove_open(path, window, cx);
        }
    }

    fn remove_open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.forget(path, cx);
        let next = self.recent.collections().iter().find(|c| c.path.exists());
        if let Some(next) = next.map(|c| c.path.clone()) {
            self.open_now(next, window, cx);
        } else {
            self.show_start(window);
            window.focus(&self.focus, cx);
        }
    }

    fn forget(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.recent.remove(path);
        if let Err(err) = self.recent.save() {
            log::warn!("can't save the recent collections: {err}");
        }
        if let Some(state) = crate::paths::state_dir()
            && let Err(err) = known::forget(&state, path)
        {
            log::warn!("can't save the known collections: {err}");
        }
        cx.notify();
    }

    fn show_start(&mut self, window: &mut Window) {
        self.screen = Screen::Start;
        window.set_window_title("Butter");
    }

    /// Remembers the chosen environment for the next time the collection opens.
    fn on_session_event(
        &mut self,
        session: &Entity<Session>,
        event: &SessionEvent,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, SessionEvent::EnvironmentChosen) {
            return;
        }
        let session = session.read(cx);
        self.recent
            .set_environment(&session.collection().root, session.environment());
        if let Err(err) = self.recent.save() {
            log::warn!("can't save the recent collections: {err}");
        }
    }

    fn on_switch_collection(
        &mut self,
        _: &SwitchCollection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Screen::Collection(open) = &self.screen {
            open.collections
                .update(cx, |switcher, cx| switcher.toggle(window, cx));
        }
    }

    fn on_choose_environment(
        &mut self,
        _: &ChooseEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Screen::Collection(open) = &self.screen {
            open.environments
                .update(cx, |switcher, cx| switcher.toggle(window, cx));
        }
    }

    /// Opens the Environments dialog, showing the chosen environment.
    fn on_collection_settings(
        &mut self,
        _: &CollectionSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_editor(cx, |editor, cx| {
            editor.open_settings(Path::new(""), window, cx);
        });
    }

    /// Copies a request as code: the one at `path`, or the one shown. An
    /// open tab's request is copied as edited, saved or not.
    fn copy_as(
        &mut self,
        language: Language,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let editor = open.editor.read(cx);
        let view = match &path {
            Some(path) => editor.request_view(path, cx),
            None => editor.active_view(),
        };
        let (path, request) = match (view, path) {
            (Some(view), _) => {
                let view = view.read(cx);
                (view.path().to_owned(), view.draft().clone())
            }
            (None, Some(path)) => match open.collection.find(&path) {
                Some(Node::Request(entry)) => (path, entry.request.clone()),
                _ => return,
            },
            (None, None) => return,
        };
        let choices = crate::copy_code::choices(cx);
        let options = snippet::Options {
            language,
            fill_variables: choices.fill_variables,
            show_secrets: choices.fill_variables && choices.secrets_once,
        };
        let session = open.session.read(cx);
        if options.show_secrets
            && let Some(environment) = session.environment().filter(|e| session.is_locked(e))
        {
            let environment = environment.to_owned();
            let this = cx.entity().downgrade();
            crate::protect_dialog::unlock(&open.session.clone(), environment, window, cx, {
                move |window, cx| {
                    this.update(cx, |this, cx| {
                        this.copy_as(language, Some(path), window, cx);
                    })
                    .ok();
                }
            });
            return;
        }
        if choices.secrets_once {
            // Secrets are asked for one copy at a time.
            cx.update_global::<crate::copy_code::CopyChoices, _>(|c, _| c.secrets_once = false);
        }
        let job = open.session.read(cx).job(&path, request);
        cx.spawn_in(window, async move |this, cx| {
            let code = cx
                .background_spawn(async move { crate::engine::write_code(&job, options) })
                .await;
            this.update(cx, |_, cx| match code {
                Ok(code) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
                    crate::toast::show(
                        crate::toast::Toast::success(format!("Copied as {}", language.label())),
                        cx,
                    );
                }
                Err(message) => {
                    crate::toast::show(crate::toast::Toast::error_message(&message), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Fill in variables in requests copied as code, or keep them; the
    /// choice is remembered.
    fn on_toggle_copy_variables(
        &mut self,
        _: &ToggleCopyVariables,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fill = !crate::copy_code::choices(cx).fill_variables;
        cx.update_global::<crate::copy_code::CopyChoices, _>(|c, _| c.fill_variables = fill);
        self.settings.copy_fills_variables = fill;
        if let Err(err) = self.settings.save() {
            crate::toast::show(
                crate::toast::Toast::error_message(format!("Couldn't save the settings: {err}")),
                cx,
            );
            cx.notify();
        }
    }

    #[allow(
        clippy::unused_self,
        reason = "action handlers are methods of the view"
    )]
    fn on_toggle_copy_secrets(
        &mut self,
        _: &ToggleCopySecrets,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.update_global::<crate::copy_code::CopyChoices, _>(|c, _| {
            c.secrets_once = !c.secrets_once;
        });
    }

    /// Shows the Convert dialog for the open collection, once unsaved
    /// edits are saved or let go: the files are about to be replaced.
    fn on_convert(&mut self, _: &ConvertCollection, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let root = open.collection.root.clone();
        let from = open.collection.format;
        let this = cx.entity().downgrade();
        let show = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
            let this = this.clone();
            crate::convert_dialog::open_dialog(
                root.clone(),
                from,
                window,
                cx,
                move |done, window, cx| {
                    this.update(cx, |this, cx| this.converted(&done, window, cx))
                        .ok();
                },
            );
        });
        let later = std::rc::Rc::clone(&show);
        if may_close(self.unsaved(cx), window, cx, move |window, cx| {
            later(window, cx);
        }) {
            show(window, cx);
        }
    }

    /// Shows the Export dialog for the collection, or the folder at `folder`
    /// (relative to the collection), once unsaved edits are saved or let
    /// go: the export is made from the files.
    fn export(&mut self, folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let root = open.collection.root.clone();
        let show = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
            crate::export_dialog::open_dialog(
                root.clone(),
                folder.clone(),
                window,
                cx,
                move |done, _, cx| Self::exported(&done, cx),
            );
        });
        let later = std::rc::Rc::clone(&show);
        if may_close(self.unsaved(cx), window, cx, move |window, cx| {
            later(window, cx);
        }) {
            show(window, cx);
        }
    }

    fn exported(done: &crate::export_dialog::Done, cx: &mut App) {
        if done.warnings.is_empty() {
            let name = done
                .path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            crate::toast::show(
                crate::toast::Toast::success(format!("Exported to {name}")),
                cx,
            );
        } else {
            crate::toast::show(
                crate::toast::Toast::warning(warnings_title("Exported", done.warnings.len()))
                    .detail(done.warnings.join(" ")),
                cx,
            );
        }
    }

    /// Opens the converted collection: read again in place, or the new
    /// folder.
    fn converted(
        &mut self,
        done: &crate::convert_dialog::Done,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if done.in_place {
            // Its files have new names: the tabs can't follow them.
            self.open_now(done.root.clone(), window, cx);
        } else {
            self.open(done.root.clone(), window, cx);
        }
        if done.warnings.is_empty() {
            crate::toast::show(crate::toast::Toast::success("Converted"), cx);
        } else {
            crate::toast::show(
                crate::toast::Toast::warning(warnings_title("Converted", done.warnings.len()))
                    .detail(done.warnings.join(" ")),
                cx,
            );
        }
    }

    fn on_edit_environments(
        &mut self,
        _: &EditEnvironments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        if open.env_editor.is_some() {
            return;
        }
        let editor = crate::env_editor::open_dialog(open.session.clone(), None, window, cx);
        let subscription = cx.subscribe_in(&editor, window, |this, _, event, window, cx| {
            if let Screen::Collection(open) = &mut this.screen {
                open.env_editor = None;
            }
            window.close_dialog(cx);
            window.focus(&this.focus, cx);
            if matches!(event, EnvEditorEvent::Quit) {
                this.on_quit(&Quit, window, cx);
            }
        });
        open.env_editor = Some((editor, subscription));
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Section::Appearance, window, cx);
    }

    fn on_show_about(&mut self, _: &ShowAbout, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Section::About, window, cx);
    }

    fn on_check_for_updates(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(Section::About, window, cx);
        crate::updates::check(cx);
    }

    /// Opens the Settings dialog at `section`, unless it is open.
    pub fn open_settings(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_dialog.is_some() {
            return;
        }
        let dialog = crate::settings_dialog::open_dialog(&self.settings, section, window, cx);
        if let Screen::Collection(open) = &self.screen {
            let name = open.collection.name.clone();
            dialog.update(cx, |dialog, cx| dialog.set_collection(name.into(), cx));
        }
        let subscription =
            cx.subscribe_in(
                &dialog,
                window,
                |this, dialog, event, window, cx| match event {
                    SettingsDialogEvent::Changed(change) => {
                        let error = this.apply_change(change, window, cx);
                        dialog.update(cx, |dialog, cx| dialog.set_error(error, cx));
                    }
                    SettingsDialogEvent::Permissions => {
                        this.settings_dialog = None;
                        window.close_dialog(cx);
                        window.focus(&this.focus, cx);
                        this.show_agent_permissions(window, cx);
                    }
                    SettingsDialogEvent::Close
                    | SettingsDialogEvent::Quit
                    | SettingsDialogEvent::Restart => {
                        this.settings_dialog = None;
                        window.close_dialog(cx);
                        window.focus(&this.focus, cx);
                        match event {
                            SettingsDialogEvent::Quit => this.on_quit(&Quit, window, cx),
                            SettingsDialogEvent::Restart => this.restart(window, cx),
                            _ => {}
                        }
                    }
                },
            );
        self.settings_dialog = Some((dialog, subscription));
    }

    #[cfg(test)]
    pub(crate) fn settings_dialog(&self) -> Option<Entity<SettingsDialog>> {
        self.settings_dialog
            .as_ref()
            .map(|(dialog, _)| dialog.clone())
    }

    /// Shows what AI agents may do with the collection, in its settings.
    pub(crate) fn show_agent_permissions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| {
            editor.open_settings(Path::new(""), window, cx);
            if let Some(settings) = editor.active_settings().cloned() {
                settings.update(cx, |settings, cx| {
                    settings.show_section(crate::settings_view::Section::Agents, cx);
                });
            }
        });
    }

    /// Applies a setting changed in the Settings dialog and saves the
    /// settings. Returns why, if they couldn't be saved.
    fn apply_change(
        &mut self,
        change: &Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        match change {
            Change::Theme(name) => {
                if theme::select(name, cx) {
                    self.settings.theme = name.to_string();
                    theme::apply(self.settings.appearance, window, cx);
                }
            }
            Change::Appearance(appearance) => {
                self.settings.appearance = *appearance;
                theme::apply(*appearance, window, cx);
            }
            Change::TabMode(mode) => {
                self.settings.tab_mode = *mode;
                if let Screen::Collection(open) = &self.screen {
                    open.editor
                        .update(cx, |editor, cx| editor.set_mode(*mode, cx));
                }
            }
            Change::Motion(motion) => {
                self.settings.motion = *motion;
                crate::motion::set(*motion, cx);
            }
            Change::EnvironmentLine(on) => self.settings.environment_line = *on,
            Change::VimMode(on) => {
                self.settings.vim_mode = *on;
                vim_mode::set_on(*on, cx);
            }
            Change::LanguageServers(on) => {
                self.settings.language_servers = *on;
                crate::language_server::set_enabled(*on);
            }
            Change::CheckForUpdates(on) => self.settings.check_for_updates = *on,
            Change::KeepHistory(on) => {
                self.settings.keep_history = *on;
                if let Screen::Collection(open) = &self.screen {
                    open.session.update(cx, |s, _| s.set_recording(*on));
                }
            }
        }
        cx.notify();
        self.settings
            .save()
            .err()
            .map(|err| format!("Couldn't save the settings: {err}"))
    }

    fn settings_button() -> ui::Button {
        ui::button("settings")
            .ghost()
            .icon(Icon::empty().path("icons/settings.svg"))
            .tooltip_with_action("Settings", &OpenSettings, Some(actions::WORKSPACE))
            .on_click(|_: &ClickEvent, window, cx| {
                window.dispatch_action(Box::new(OpenSettings), cx);
            })
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    /// Gives the sidebar this width, or its usual one.
    fn resize_sidebar(&mut self, width: Option<f32>, window: &Window, cx: &mut Context<Self>) {
        let within = f32::from(window.viewport_size().width);
        if !self.layout.set_sidebar(width, within) {
            return;
        }
        cx.notify();
        self.save_layout(cx);
    }

    /// Gives the open Agents bar this height in a sidebar this high, or its
    /// usual share.
    fn resize_agents(&mut self, height: Option<f32>, sidebar: f32, cx: &mut Context<Self>) {
        if !self.layout.set_agents(height, sidebar) {
            return;
        }
        let share = self.layout.agents();
        if let Screen::Collection(open) = &self.screen {
            open.agents.update(cx, |bar, cx| bar.set_share(share, cx));
        }
        self.save_layout(cx);
    }

    /// Saves the sizes of panels once they stop changing.
    fn save_layout(&mut self, cx: &mut Context<Self>) {
        self.layout_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LAYOUT_SAVE_DELAY).await;
            this.update(cx, |this, _| {
                if let Err(err) = this.layout.save() {
                    log::warn!("can't save the layout: {err}");
                }
            })
            .ok();
        }));
    }

    /// The line between the sidebar and the rest, which can be dragged. A
    /// double click gives the sidebar its usual width again.
    fn sidebar_edge(cx: &Context<Self>) -> impl IntoElement + use<> {
        resize_handle("sidebar-edge", Axis::Horizontal)
            .debug_selector(|| "sidebar-edge".to_owned())
            .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_double_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.resize_sidebar(None, window, cx);
            }))
    }

    /// Gives the window the zoom chosen, and keeps it for the next start.
    fn follow_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let zoom = crate::zoom::current(cx);
        window.set_zoom(zoom.factor(), cx);
        if self.settings.zoom != zoom {
            self.settings.zoom = zoom;
            self.save_settings(cx);
        }
        cx.notify();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = self.settings.save() {
            crate::toast::show(
                crate::toast::Toast::error_message(format!("Couldn't save the settings: {err}")),
                cx,
            );
        }
    }

    fn on_cycle_appearance(
        &mut self,
        _: &CycleAppearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.appearance = self.settings.appearance.next();
        theme::apply(self.settings.appearance, window, cx);
        self.save_settings(cx);
        cx.notify();
    }

    fn appearance_button(&self) -> ui::Button {
        let appearance = self.settings.appearance;
        let icon = match appearance {
            Appearance::System => Icon::empty().path("icons/sun-moon.svg"),
            Appearance::Light => Icon::new(IconName::Sun),
            Appearance::Dark => Icon::new(IconName::Moon),
        };
        let tip = format!("Appearance: {}", appearance.label());
        ui::button("appearance")
            .ghost()
            .icon(icon)
            .tooltip(tip)
            .on_click(|_: &ClickEvent, window, cx| {
                window.dispatch_action(Box::new(CycleAppearance), cx);
            })
    }

    fn render_start(&self, cx: &Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let opening = match &self.screen {
            Screen::Opening { path, .. } => Some(display_path(path)),
            _ => None,
        };
        let recent = self.recent.collections().to_vec();

        v_flex()
            .id("start")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w(px(440.0))
                    .max_w_full()
                    .px_4()
                    .pt(px(96.0))
                    .pb_8()
                    .gap_6()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(ui::logo(44.0))
                            .child(div().text_size(px(24.0)).font_semibold().child("Butter")),
                    )
                    .child(Self::render_start_buttons(opening.is_some()))
                    .when_some(opening, |this, path| {
                        this.child(
                            div()
                                .text_color(colors.text_secondary)
                                .child(format!("Opening {path}…")),
                        )
                    })
                    .when(!recent.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .px_2()
                                        .pb_1()
                                        .text_size(px(12.0))
                                        .font_medium()
                                        .text_color(colors.text_secondary)
                                        .child("Recent"),
                                )
                                .children(recent.into_iter().enumerate().map(|(i, entry)| {
                                    Self::render_recent(i, &entry.path, &entry.name, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Open, New collection and Import, greyed while a collection opens.
    fn render_start_buttons(opening: bool) -> impl IntoElement {
        h_flex()
            .flex_wrap()
            .gap_3()
            .child(
                ui::button("open")
                    .primary()
                    .label("Open collection…")
                    .icon(IconName::FolderOpen)
                    .inactive(opening)
                    .loading(opening)
                    .tooltip_with_action(
                        "Open collection",
                        &OpenCollection,
                        Some(actions::WORKSPACE),
                    )
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(OpenCollection), cx);
                    }),
            )
            .child(
                ui::button("new-collection")
                    .outline()
                    .label("New collection…")
                    .icon(IconName::Plus)
                    .inactive(opening)
                    .tooltip_with_action("New collection", &NewCollection, Some(actions::WORKSPACE))
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(NewCollection), cx);
                    }),
            )
            .child(
                ui::button("import")
                    .outline()
                    .label("Import…")
                    .icon(Icon::empty().path("icons/download.svg"))
                    .inactive(opening)
                    .tooltip_with_action("Import", &ImportFile, Some(actions::WORKSPACE))
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(ImportFile), cx);
                    }),
            )
    }

    fn render_recent(index: usize, path: &Path, name: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let missing = !path.exists();
        let open_path = path.to_owned();
        let remove_path = path.to_owned();
        let remove_name = name.to_owned();
        h_flex()
            .id(("recent", index))
            .debug_selector(move || format!("recent-{index}"))
            .role(gpui::Role::Button)
            .aria_label(name.to_owned())
            .aria_description(if missing {
                format!("{} (not found)", display_path(path))
            } else {
                display_path(path)
            })
            .group("recent-row")
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|style| style.bg(colors.raised))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open(open_path.clone(), window, cx);
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_medium()
                            .truncate()
                            .when(missing, |this| this.text_color(colors.text_secondary))
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(colors.text_secondary)
                            .truncate()
                            .child(if missing {
                                format!("{} (not found)", display_path(path))
                            } else {
                                display_path(path)
                            }),
                    ),
            )
            .child(
                div()
                    .invisible()
                    .group_hover("recent-row", gpui::Styled::visible)
                    .child(
                        ui::button(("remove-recent", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .debug_selector(|| "remove-recent".to_owned())
                            .tooltip("Remove from Butter")
                            .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                Self::ask_to_remove(remove_path.clone(), &remove_name, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// The collection's folder and counts, or while a Vim editor has focus,
    /// its command line and mode.
    fn render_status_bar(
        &self,
        collection: &Collection,
        git: Option<&git::Status>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let requests = collection.requests().len();
        let vim = vim_mode::shown(cx).cloned();
        // A command being typed, or what the last one said, takes the place
        // of the collection's details, as Vim's command line does.
        let vim_line = vim
            .as_ref()
            .and_then(|s| s.command_line.clone().or_else(|| s.message.clone()));
        h_flex()
            .h(px(STATUS_HEIGHT))
            .flex_none()
            .px_2()
            .gap_2()
            .text_size(px(11.5))
            .text_color(colors.text_secondary)
            .bg(colors.panel)
            .border_t_1()
            .border_color(theme.border)
            .map(|bar| match vim_line {
                Some(line) => {
                    let error = line.starts_with('E') && line[1..].starts_with(char::is_numeric);
                    let typing = vim.as_ref().is_some_and(|s| s.command_line.is_some());
                    let color = if error {
                        colors.status_client_error
                    } else if typing {
                        theme.foreground
                    } else {
                        colors.text_secondary
                    };
                    bar.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_color(color)
                            .child(line),
                    )
                }
                None => bar
                    .child(div().truncate().child(display_path(&collection.root)))
                    .child("·")
                    .child(plural(requests, "request", "requests"))
                    .child("·")
                    .child(plural(
                        collection.environments.len(),
                        "environment",
                        "environments",
                    ))
                    .children(git.map(|status| render_git_status(status, cx))),
            })
            .map(|bar| match vim {
                Some(status) => bar
                    .child(render_vim_status(status, cx))
                    .child(div().flex_none().w(px(1.0)).h(px(13.0)).bg(theme.border)),
                None => bar.child(div().flex_1()),
            })
            .children(crate::zoom::indicator(cx))
            .child(self.version.clone())
    }

    fn render_collection(&self, open: &Open, window: &Window, cx: &Context<Self>) -> AnyElement {
        let sidebar_width = self.layout.sidebar(window.viewport_size().width.into());
        let least_requests = if crate::agents::enabled(cx) {
            crate::layout::LEAST_REQUESTS
        } else {
            0.0
        };
        let collection = &open.collection;
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let line = open
            .session
            .read(cx)
            .environment_color()
            .filter(|_| self.settings.environment_line);
        let header = h_flex()
            .relative()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .px(px(14.0))
            .gap(px(10.0))
            .bg(colors.panel)
            .border_b_1()
            .border_color(theme.border)
            .child(ui::logo(28.0))
            .child(div().min_w_0().ml(px(-6.0)).child(open.collections.clone()))
            .child(div().flex_1())
            .child(open.environments.clone())
            .child(self.appearance_button())
            .child(Self::settings_button())
            // The border takes the colour too, and is the line's other half.
            .when_some(line, gpui::Styled::border_color)
            .children(line.map(environment_line));

        let main = v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .child(div().flex_1().min_h_0().child(open.editor.clone()))
            .when(self.sidebar_open, |main| main.child(Self::sidebar_edge(cx)));

        let git = open.git.as_ref().and_then(|g| g.status.as_deref());
        let status = self.render_status_bar(collection, git, cx);

        v_flex()
            .size_full()
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<SidebarEdge>, window, cx| {
                            let width = event.event.position.x - event.bounds.left();
                            this.resize_sidebar(Some(width.into()), window, cx);
                        },
                    ))
                    .when(self.sidebar_open, |this| {
                        this.child(
                            div()
                                .debug_selector(|| "sidebar".to_owned())
                                .w(px(sidebar_width))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .on_drag_move(cx.listener(
                                    |this, event: &DragMoveEvent<AgentsEdge>, _, cx| {
                                        let sidebar = event.bounds;
                                        let height = sidebar.bottom() - event.event.position.y;
                                        let high = sidebar.size.height.into();
                                        this.resize_agents(Some(height.into()), high, cx);
                                    },
                                ))
                                .child(div().flex_1().min_h(px(least_requests)).map(|d| {
                                    if open.showing_history {
                                        d.child(open.history.clone())
                                    } else {
                                        d.child(open.sidebar.clone())
                                    }
                                }))
                                .when(crate::agents::enabled(cx), |d| d.child(open.agents.clone())),
                        )
                    })
                    .child(main),
            )
            .child(status)
            .into_any_element()
    }
}

/// The right of the status bar while a Vim editor has focus: the keys of an
/// unfinished command, a macro being recorded, and the mode.
fn render_vim_status(status: butter_vim::Status, cx: &App) -> impl IntoElement {
    let colors = theme::colors(cx);
    let mode = match status.mode {
        butter_vim::Mode::Normal if status.one_command => "(INSERT)",
        butter_vim::Mode::Normal => "NORMAL",
        butter_vim::Mode::Insert => "INSERT",
        butter_vim::Mode::Replace => "REPLACE",
        butter_vim::Mode::Visual => "VISUAL",
        butter_vim::Mode::VisualLine => "VISUAL LINE",
    };
    h_flex()
        .ml_auto()
        .flex_none()
        .gap_3()
        .font_family("JetBrains Mono")
        // While a command line is typed it shows on the left, keys and all.
        .when(
            !status.keys.is_empty() && status.command_line.is_none(),
            |this| this.child(status.keys),
        )
        .children(status.recording.map(|r| format!("recording @{r}")))
        .child(
            div()
                .font_semibold()
                .text_color(colors.accent_text)
                .child(mode),
        )
}

/// Asks about unsaved edits before the window closes or Butter quits.
/// Returns whether it may go ahead now; when not, `then` runs once the
/// person has chosen to save or not.
pub fn may_close(
    unsaved: Vec<TabView>,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(&mut Window, &mut App) + 'static,
) -> bool {
    let title = match unsaved.as_slice() {
        [] => return true,
        [one] => one.save_question(cx),
        many if many.iter().all(|v| matches!(v, TabView::Request(_))) => {
            format!("Save changes to {} requests?", many.len())
        }
        many => format!("Save changes to {} files?", many.len()),
    };
    confirm_unsaved(&title, unsaved, window, cx, move |go, window, cx| {
        if go {
            then(window, cx);
        }
    });
    false
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Whether a change to `path` can change what the collection shows. Hidden
/// files and folders (Git's, Butter's local settings, temporary files from
/// saving) and ignored dependency folders can't.
fn affects_collection(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    !rel.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.starts_with('.') || name == "node_modules"
    })
}

/// The chosen environment's colour along the bottom of the header.
fn environment_line(color: gpui::Hsla) -> impl IntoElement {
    div()
        .debug_selector(|| "environment-line".to_owned())
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(1.0))
        .bg(color)
}

/// The branch, how many of the collection's files changed, and how the
/// branch stands against its upstream.
fn render_git_status(status: &git::Status, cx: &Context<Workspace>) -> impl IntoElement {
    use std::fmt::Write as _;
    let branch = status.branch.to_string();
    let changed = status.files.len();
    let mut label = format!("Branch {branch}");
    if changed > 0 {
        let _ = write!(
            label,
            ", {}",
            plural(changed, "changed file", "changed files")
        );
    }
    if status.ahead > 0 {
        let _ = write!(label, ", {} to push", status.ahead);
    }
    if status.behind > 0 {
        let _ = write!(label, ", {} to pull", status.behind);
    }
    let muted = cx.theme().muted_foreground;
    h_flex()
        .id("git-status")
        .role(gpui::Role::Button)
        .aria_label(SharedString::from(label))
        .flex_none()
        .gap_2()
        .cursor_pointer()
        .hover(|s| s.text_color(cx.theme().foreground))
        .on_click(|_: &ClickEvent, window, cx| {
            window.dispatch_action(Box::new(ShowGitPanel), cx);
        })
        .child("·")
        .child(
            h_flex()
                .gap_1()
                .child(
                    Icon::empty()
                        .path("icons/git-branch.svg")
                        .xsmall()
                        .text_color(muted),
                )
                .child(div().max_w(px(220.0)).truncate().child(branch)),
        )
        .when(changed > 0, |d| {
            d.child("·").child(plural(changed, "change", "changes"))
        })
        .when(status.ahead > 0 || status.behind > 0, |d| {
            d.child(
                h_flex()
                    .gap_1p5()
                    .when(status.ahead > 0, |d| d.child(format!("↑{}", status.ahead)))
                    .when(status.behind > 0, |d| {
                        d.child(format!("↓{}", status.behind))
                    }),
            )
        })
}

/// Reads the collection holding `path`, for display: errors are sentences.
fn read_collection(path: &Path) -> Result<Collection, String> {
    if !path.exists() {
        return Err(format!("{} doesn't exist.", display_path(path)));
    }
    let Some(root) = Collection::find_root(path) else {
        return Err(format!(
            "{} isn't a collection: no collection file in it or the folders above it.",
            display_path(path)
        ));
    };
    Collection::open(&root).map_err(|err| format!("Couldn't open the collection: {err}"))
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Workspace {
    /// What there is without a collection: the start screen, with the
    /// buttons and the version where a collection has them.
    fn render_start_page(&self, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .justify_end()
                    .p_2()
                    .child(self.appearance_button())
                    .child(Self::settings_button()),
            )
            .child(div().flex_1().min_h_0().child(self.render_start(cx)))
            // Where the status bar has it.
            .child(
                h_flex()
                    .h(px(STATUS_HEIGHT))
                    .flex_none()
                    .justify_end()
                    .px_2()
                    .gap(px(6.0))
                    .children(crate::zoom::indicator(cx))
                    .child(self.version.clone()),
            )
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let content = match &self.screen {
            Screen::Collection(open) => self.render_collection(open, window, cx),
            Screen::Opening { slow: false, .. } => div().into_any_element(),
            Screen::Start | Screen::Opening { .. } => self.render_start_page(cx),
        };
        div()
            .key_context(actions::WORKSPACE)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_open_palette))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_switch_collection))
            .on_action(cx.listener(Self::on_new_collection))
            .on_action(cx.listener(Self::on_import))
            .on_drop(cx.listener(Self::on_drop_paths))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_show_history))
            .on_action(cx.listener(Self::on_show_requests))
            .on_action(cx.listener(Self::on_toggle_history))
            .on_action(cx.listener(Self::on_cycle_appearance))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_show_about))
            .on_action(cx.listener(Self::on_check_for_updates))
            .on_action(cx.listener(Self::on_new_request))
            .on_action(cx.listener(Self::on_new_folder))
            .on_action(cx.listener(Self::on_save))
            .on_action(cx.listener(Self::on_focus_url))
            .on_action(cx.listener(Self::on_focus_sidebar))
            .map(|root| Self::view_actions(root, cx))
            .on_action(cx.listener(Self::on_send))
            .on_action(cx.listener(Self::on_send_several))
            .on_action(cx.listener(Self::on_compare_environments))
            .on_action(cx.listener(Self::on_compare_with_last))
            .on_action(cx.listener(Self::on_save_as_example))
            .on_action(cx.listener(Self::on_new_example))
            .on_action(cx.listener(Self::on_open_example))
            .on_action(cx.listener(Self::on_choose_environment))
            .on_action(cx.listener(Self::on_edit_environments))
            .on_action(cx.listener(Self::on_collection_settings))
            .on_action(cx.listener(Self::on_remove_collection))
            .on_action(cx.listener(Self::on_convert))
            .on_action(cx.listener(|this, _: &ExportCollection, window, cx| {
                this.export(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GitHistory, window, cx| {
                this.git_history(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowGitPanel, window, cx| {
                this.git_panel(window, cx);
            }))
            .on_action(cx.listener(Self::on_show_api_spec))
            .on_action(cx.listener(|this, _: &ShowMockServer, window, cx| {
                this.with_editor(cx, |editor, cx| editor.open_mock(window, cx));
            }))
            .on_action(cx.listener(Self::on_toggle_mock_server))
            .on_action(cx.listener(|this, _: &RunCollection, window, cx| {
                this.run_collection(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyAsCurl, window, cx| {
                this.copy_as(Language::Curl, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyAsHttpie, window, cx| {
                this.copy_as(Language::Httpie, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyAsFetch, window, cx| {
                this.copy_as(Language::Fetch, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyAsPython, window, cx| {
                this.copy_as(Language::Python, None, window, cx);
            }))
            .on_action(cx.listener(Self::on_toggle_copy_variables))
            .on_action(cx.listener(Self::on_toggle_copy_secrets))
            .on_action(cx.listener(Self::on_close_tab))
            .on_action(cx.listener(Self::on_next_tab))
            .on_action(cx.listener(Self::on_previous_tab))
            .on_action(cx.listener(Self::on_reopen))
            .on_action(cx.listener(Self::on_back))
            .on_action(cx.listener(Self::on_forward))
            .on_action(cx.listener(Self::on_quit))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(theme.font_size)
            .child(content)
            .child(crate::toast::layer(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections")
            .join(name)
    }

    #[test]
    fn opens_from_the_root_a_subfolder_or_a_file() {
        for path in [
            fixture("shop-butter"),
            fixture("shop-butter/orders/fulfilment"),
            fixture("shop-butter/orders/list-orders.butter"),
            fixture("shop"),
        ] {
            let collection = read_collection(&path).unwrap();
            assert!(!collection.requests().is_empty(), "{}", path.display());
        }
    }

    #[test]
    fn missing_and_non_collection_folders_are_explained() {
        let err = read_collection(Path::new("/no/such/folder")).unwrap_err();
        assert!(err.ends_with("doesn't exist."), "{err}");
        let dir = tempfile::tempdir().unwrap();
        let err = read_collection(dir.path()).unwrap_err();
        assert!(err.contains("isn't a collection"), "{err}");
    }

    #[test]
    fn only_visible_files_trigger_reloads() {
        let root = Path::new("/c");
        assert!(affects_collection(root, Path::new("/c/orders/list.butter")));
        assert!(affects_collection(root, Path::new("/c/orders")));
        assert!(!affects_collection(root, Path::new("/c/.git/index")));
        assert!(!affects_collection(
            root,
            Path::new("/c/.butter/local.json")
        ));
        assert!(!affects_collection(
            root,
            Path::new("/c/orders/.list.butter.42.tmp")
        ));
        assert!(!affects_collection(
            root,
            Path::new("/c/node_modules/x/y.butter")
        ));
        assert!(!affects_collection(root, Path::new("/elsewhere/a.butter")));
    }

    #[test]
    fn counts_read_naturally() {
        assert_eq!(plural(1, "request", "requests"), "1 request");
        assert_eq!(plural(0, "request", "requests"), "0 requests");
        assert_eq!(plural(7, "request", "requests"), "7 requests");
    }
}

#[cfg(test)]
pub mod ui_tests;

/// "Exported with 2 warnings", for `what` done with `count` warnings.
fn warnings_title(what: &str, count: usize) -> String {
    if count == 1 {
        format!("{what} with a warning")
    } else {
        format!("{what} with {count} warnings")
    }
}
