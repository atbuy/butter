//! The Import dialog. First a preview: what the files hold, filters for HAR
//! files, and where the requests go. Then, when anything was left out or
//! changed, the report, which can be saved.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Format, ImportSettings, Synced, file_stem};
use butter_core::import::har::{self, Kind};
use butter_core::import::{self, Import, ImportError, Level, Options, Report, Source};
use butter_core::secrets::SecretStore;
use butter_core::specification::{self, address};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::radio::RadioGroup;
use gpui_component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::paths::display_path;
use crate::session::store_of;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// The most requests listed under one note of the report.
const MAX_PLACES: usize = 5;

/// Where imported requests go.
#[derive(Debug, Clone)]
pub enum Destination {
    /// A new collection, in a folder named after it inside `location`.
    New { location: PathBuf },
    /// A folder of an open collection: `dir` is relative to `root`, empty
    /// for the top level.
    Into {
        root: PathBuf,
        dir: PathBuf,
        name: String,
        format: Format,
    },
}

/// What was read and recognised, ready for the dialog.
#[derive(Clone)]
pub struct Loaded {
    /// The files' names, in the order given.
    file_names: Vec<String>,
    /// A HAR file's text, read again when its filters change.
    text: Arc<str>,
    source: Source,
    /// HAR files: the entries by host and kind.
    overview: Option<har::Overview>,
    /// Kinds chosen at first: those an API client usually wants.
    kinds: Vec<Kind>,
    preview: Result<Import, ImportError>,
    /// Where the API description is, when that is what is imported.
    specification: Option<Origin>,
}

/// Where an API description was read.
#[derive(Debug, Clone)]
enum Origin {
    File(PathBuf),
    Address(String),
}

impl Origin {
    /// Notes in the collection in `root` where the requests in `home` come
    /// from. When it can't be, the requests are there all the same.
    fn remember(&self, root: &Path, home: &Path, text: &str) {
        // Read again: the import made its folders.
        let Ok(collection) = Collection::open(root) else {
            return;
        };
        let _ = match self {
            Origin::File(file) => specification::remember(&collection, home, file),
            Origin::Address(url) => address::keep(&collection, home, url, text),
        };
    }
}

/// Reads the API description fetched from `url`.
///
/// # Errors
///
/// Returns a sentence saying why it can't be imported.
pub fn load_fetched(url: &str, text: String) -> Result<Loaded, String> {
    let options = Options {
        address: Some(url.to_owned()),
        ..Options::default()
    };
    let source =
        import::detect(&text).ok_or_else(|| sentence(&ImportError::NotRecognized.to_string()))?;
    Ok(Loaded {
        file_names: vec![url.to_owned()],
        preview: import::read(&text, &options),
        text: text.into(),
        source,
        overview: None,
        kinds: Vec::new(),
        specification: Some(Origin::Address(url.to_owned())),
    })
}

/// Reads `paths` and works out what each is: a collection file with its
/// environment files, say. Slow for large files: run it in the background.
///
/// # Errors
///
/// Returns a sentence saying why the files can't be imported.
pub fn load(paths: &[PathBuf]) -> Result<Loaded, String> {
    let mut file_names = Vec::new();
    let mut texts = Vec::new();
    for path in paths {
        let (file_name, text, source) = read_file(path)?;
        if source == Source::Har && paths.len() > 1 {
            return Err(format!("{file_name} is a HAR file: import it on its own."));
        }
        file_names.push(file_name);
        texts.push((text, source));
    }
    let Some((text, source)) = texts.first().cloned() else {
        return Err("Choose a file to import.".to_owned());
    };
    if texts.len() > 1 {
        let mut imports = Vec::new();
        for ((text, _), name) in texts.iter().zip(&file_names) {
            let read = import::read(text, &Options::default())
                .map_err(|e| sentence(&format!("{name}: {e}")))?;
            imports.push(read);
        }
        let preview = Import::merge(imports).ok_or_else(|| "Choose a file to import.".to_owned());
        let preview = preview?;
        return Ok(Loaded {
            file_names,
            text,
            source: preview.source,
            overview: None,
            kinds: Vec::new(),
            preview: Ok(preview),
            specification: None,
        });
    }
    let (overview, kinds) = if source == Source::Har {
        let overview = har::overview(&text).map_err(|e| sentence(&e.to_string()))?;
        let mut kinds: Vec<Kind> = overview
            .kinds
            .iter()
            .map(|(k, _)| *k)
            .filter(|k| k.is_api())
            .collect();
        if kinds.is_empty() {
            kinds = overview.kinds.iter().map(|(k, _)| *k).collect();
        }
        (Some(overview), kinds)
    } else {
        (None, Vec::new())
    };
    let options = Options {
        hosts: Vec::new(),
        kinds: kinds.clone(),
        address: None,
    };
    let preview = import::read(&text, &options);
    let specification =
        matches!(source, Source::OpenApi { .. }).then(|| Origin::File(paths[0].clone()));
    Ok(Loaded {
        file_names,
        text,
        source,
        overview,
        kinds,
        preview,
        specification,
    })
}

/// A file's name, its text, and what it is.
fn read_file(path: &Path) -> Result<(String, Arc<str>, Source), String> {
    let file_name = path
        .file_name()
        .map_or_else(|| display_path(path), |n| n.to_string_lossy().into_owned());
    let bytes =
        std::fs::read(path).map_err(|e| sentence(&format!("Couldn't read {file_name}: {e}")))?;
    let text: Arc<str> = String::from_utf8(bytes)
        .map_err(|_| format!("{file_name} isn't text, so it can't be imported."))?
        .into();
    let Some(source) = import::detect(&text) else {
        return Err(format!(
            "{file_name} isn't something Butter can import: it isn't a cURL command, a HAR file, or a collection, environment or workspace export."
        ));
    };
    Ok((file_name, text, source))
}

/// What the import made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    /// The collection's folder.
    pub root: PathBuf,
    /// Whether the collection was made for the import.
    pub new: bool,
    /// The request to show: the only one, when one was imported.
    pub show: Option<PathBuf>,
}

pub enum ImportEvent {
    Finished(Finished),
}

enum Stage {
    Preview,
    /// Imported, with notes to read.
    Report {
        summary: String,
        /// What went wrong after the files were written: secrets that
        /// couldn't be stored, environments that got another name.
        warnings: Vec<String>,
        /// The import's notes, or an update's.
        report: Report,
        finished: Finished,
    },
}

pub struct ImportForm {
    loaded: Loaded,
    hosts: Vec<String>,
    computing: Task<()>,
    destination: Destination,
    name: Entity<InputState>,
    location: PathBuf,
    format: Format,
    error: Option<String>,
    busy: bool,
    stage: Stage,
    /// Where secret values go; the collection's own store unless set.
    store: Option<Arc<dyn SecretStore>>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ImportEvent> for ImportForm {}

impl ImportForm {
    pub fn new(
        loaded: Loaded,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let stem = loaded
            .preview
            .as_ref()
            .ok()
            .and_then(|i| i.name.clone())
            .unwrap_or_else(|| loaded.stem());
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Collection name")
                .default_value(stem)
        });
        let subscription = cx.subscribe_in(&name, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) && this.error.is_some() {
                this.error = None;
                cx.notify();
            }
        });
        let hosts = loaded
            .overview
            .as_ref()
            .map_or_default(|o| o.hosts.iter().map(|(h, _)| h.clone()).collect());
        let location = match &destination {
            Destination::New { location } => location.clone(),
            Destination::Into { root, .. } => root.clone(),
        };
        Self {
            loaded,
            hosts,
            computing: Task::ready(()),
            destination,
            name,
            location,
            format: Format::Butter,
            error: None,
            busy: false,
            stage: Stage::Preview,
            store: None,
            focus: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    #[cfg(test)]
    pub fn preview(&self) -> Result<&Import, &ImportError> {
        self.loaded.preview.as_ref()
    }

    pub fn is_report(&self) -> bool {
        matches!(self.stage, Stage::Report { .. })
    }

    fn options(&self) -> Options {
        let all_hosts = self
            .loaded
            .overview
            .as_ref()
            .is_none_or(|o| o.hosts.len() == self.hosts.len());
        Options {
            hosts: if all_hosts {
                Vec::new()
            } else {
                self.hosts.clone()
            },
            kinds: self.loaded.kinds.clone(),
            address: None,
        }
    }

    pub fn toggle_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        if let Some(i) = self.loaded.kinds.iter().position(|k| *k == kind) {
            self.loaded.kinds.remove(i);
        } else {
            self.loaded.kinds.push(kind);
        }
        self.refilter(cx);
    }

    pub fn toggle_host(&mut self, host: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.hosts.iter().position(|h| h == host) {
            self.hosts.remove(i);
        } else {
            self.hosts.push(host.to_owned());
        }
        self.refilter(cx);
    }

    /// Reads the file again with the filters as now chosen.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let options = self.options();
        let text = Arc::clone(&self.loaded.text);
        let no_kinds = options.kinds.is_empty();
        let no_hosts = self.hosts.is_empty();
        cx.notify();
        if no_kinds || no_hosts {
            self.loaded.preview = Err(ImportError::Empty(Source::Har));
            self.computing = Task::ready(());
            return;
        }
        self.computing = cx.spawn(async move |this, cx| {
            let preview = cx
                .background_spawn(async move { import::read(&text, &options) })
                .await;
            this.update(cx, |this, cx| {
                this.loaded.preview = preview;
                cx.notify();
            })
            .ok();
        });
    }

    #[cfg(test)]
    pub fn use_secret_store(&mut self, store: Arc<dyn SecretStore>) {
        self.store = Some(store);
    }

    #[cfg(test)]
    pub fn set_format(&mut self, format: Format) {
        self.format = format;
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn name_text(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    /// Writes the requests, then shows the report, or finishes when there is
    /// nothing in it.
    pub fn import(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.is_report() {
            return;
        }
        let Ok(preview) = &self.loaded.preview else {
            return;
        };
        let imported = preview.clone();
        let counts = preview.counts();
        let empty_report = preview.report.is_empty();
        let destination = match &self.destination {
            Destination::Into { root, dir, .. } => (root.clone(), Some(dir.clone()), String::new()),
            Destination::New { .. } => {
                let name = self.name_text(cx);
                if name.is_empty() {
                    self.error = Some("Give the collection a name.".to_owned());
                    cx.notify();
                    return;
                }
                (self.location.join(file_stem(&name)), None, name)
            }
        };
        let format = self.format;
        let store = self.store.clone();
        let specification = self.loaded.specification.clone();
        let text = Arc::clone(&self.loaded.text);
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (root, dir, name) = destination;
            let new = dir.is_none();
            let result = cx
                .background_spawn({
                    let root = root.clone();
                    let imported = imported.clone();
                    async move {
                        if new {
                            Collection::create(&root, &name, format).map_err(|e| e.to_string())?;
                        }
                        let collection = Collection::open(&root).map_err(|e| e.to_string())?;
                        let store = store.unwrap_or_else(|| store_of(&root));
                        let settings = if new {
                            ImportSettings::Collection
                        } else {
                            ImportSettings::Folder
                        };
                        let added = collection
                            .add_import(
                                &dir.unwrap_or_default(),
                                &imported,
                                settings,
                                store.as_ref(),
                            )
                            .map_err(|e| e.to_string())?;
                        if let (Some(origin), Some(home)) = (&specification, &added.home) {
                            origin.remember(&root, home, &text);
                        }
                        Ok::<_, String>(added)
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(mut added) => {
                        let show = added
                            .paths
                            .first()
                            .map(|p| root.join(p))
                            .filter(|p| counts == (1, 0) && p.is_file());
                        let finished = Finished { root, new, show };
                        let warnings = warnings(&imported, &added);
                        if let Some(synced) = added.sync.take() {
                            // An update always says what it did.
                            this.stage = Stage::Report {
                                summary: this.update_summary(&imported, &synced),
                                warnings,
                                report: synced.report,
                                finished,
                            };
                        } else if empty_report && warnings.is_empty() {
                            cx.emit(ImportEvent::Finished(finished));
                        } else {
                            this.stage = Stage::Report {
                                summary: this.summary(&imported),
                                warnings,
                                report: imported.report.clone(),
                                finished,
                            };
                        }
                    }
                    Err(err) => this.error = Some(sentence(&err)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn summary(&self, imported: &Import) -> String {
        let what = found(imported);
        match &self.destination {
            Destination::Into { name, .. } => format!("Imported {what} into {name}."),
            Destination::New { .. } => format!("Imported {what} into a new collection."),
        }
    }

    fn update_summary(&self, imported: &Import, synced: &Synced) -> String {
        let name = match &self.destination {
            Destination::Into { name, .. } => name.as_str(),
            Destination::New { .. } => "the collection",
        };
        let new = synced.news();
        let mut there = format!(
            "{} already there",
            plural(synced.unchanged + synced.review, "request", "requests")
        );
        if synced.review > 0 {
            let _ = write!(there, ", {} to review", synced.review);
        }
        format!(
            "Updated {name} from {} {}: {new}; {there}.",
            imported.source.article(),
            imported.source
        )
    }

    /// Closes the report.
    pub fn done(&mut self, cx: &mut Context<Self>) {
        if let Stage::Report { finished, .. } = &self.stage {
            cx.emit(ImportEvent::Finished(finished.clone()));
        }
    }

    fn report(&self) -> Option<&Report> {
        match &self.stage {
            Stage::Report { report, .. } => Some(report),
            Stage::Preview => self.loaded.preview.as_ref().ok().map(|i| &i.report),
        }
    }

    fn save_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.report().map(Report::to_text) else {
            return;
        };
        let stem = self.loaded.stem();
        let chosen =
            cx.prompt_for_new_path(&self.location, Some(&format!("{stem}-import-report.txt")));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let written = cx
                .background_spawn({
                    let path = path.clone();
                    async move { std::fs::write(&path, report) }
                })
                .await;
            this.update(cx, |this, cx| {
                this.error = written
                    .err()
                    .map(|e| sentence(&format!("Couldn't save the report: {e}")));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn choose_location(window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = picked.await
                && let Some(path) = paths.pop()
            {
                this.update(cx, |this, cx| {
                    this.location = path;
                    this.error = None;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn label(text: &'static str, cx: &App) -> impl IntoElement {
        div()
            .text_size(px(12.0))
            .font_medium()
            .text_color(theme::colors(cx).text_secondary)
            .child(text)
    }

    fn render_source(&self, cx: &App) -> impl IntoElement {
        let colors = theme::colors(cx);
        let detail = match &self.loaded.overview {
            Some(o) => format!(
                "{} · {}",
                self.loaded.source,
                plural(o.total, "entry", "entries")
            ),
            None => self.loaded.source.to_string(),
        };
        let names = &self.loaded.file_names;
        let label = match &self.loaded.specification {
            Some(Origin::Address(_)) => "Address",
            _ if names.len() == 1 => "File",
            _ => "Files",
        };
        v_flex().gap_1p5().child(Self::label(label, cx)).child(
            h_flex()
                .gap_2()
                .min_w_0()
                .child(div().truncate().child(names.join(", ")))
                .child(
                    div()
                        .flex_none()
                        .text_color(colors.text_secondary)
                        .child(detail),
                ),
        )
    }

    fn render_filters(&self, overview: &har::Overview, cx: &mut Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let count = |n: usize| {
            div()
                .text_color(colors.text_secondary)
                .text_size(px(12.0))
                .child(n.to_string())
        };
        let kinds = overview.kinds.iter().map(|(kind, n)| {
            let kind = *kind;
            h_flex()
                .gap_1p5()
                .child(
                    ui::checkbox(("kind", kind as usize))
                        .label(kind.label())
                        .checked(self.loaded.kinds.contains(&kind))
                        .on_click(
                            cx.listener(move |this, _: &bool, _, cx| this.toggle_kind(kind, cx)),
                        ),
                )
                .child(count(*n))
        });
        let hosts = overview.hosts.iter().enumerate().map(|(i, (host, n))| {
            let toggled = host.clone();
            h_flex()
                .gap_1p5()
                .min_w_0()
                .child(
                    ui::checkbox(("host", i))
                        .label(host.clone())
                        .checked(self.hosts.contains(host))
                        .on_click(cx.listener(move |this, _: &bool, _, cx| {
                            this.toggle_host(&toggled, cx);
                        })),
                )
                .child(count(*n))
        });
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1p5()
                    .child(Self::label("Kinds", cx))
                    .child(h_flex().flex_wrap().gap_x_4().gap_y_1p5().children(kinds)),
            )
            .child(
                v_flex().gap_1p5().child(Self::label("Hosts", cx)).child(
                    v_flex()
                        .id("hosts")
                        .max_h(px(132.0))
                        .overflow_y_scroll()
                        .gap_1p5()
                        .children(hosts),
                ),
            )
            .into_any_element()
    }

    fn render_found(&self, cx: &App) -> impl IntoElement {
        let colors = theme::colors(cx);
        let text = match &self.loaded.preview {
            Ok(import) => {
                let lost = import
                    .report
                    .notes()
                    .iter()
                    .filter(|n| n.level == Level::Lost)
                    .count();
                let mut text = found(import);
                if lost > 0 {
                    let _ = write!(text, " · {} not imported", plural(lost, "thing", "things"));
                }
                text
            }
            Err(ImportError::Empty(_)) => "Nothing to import with these filters".to_owned(),
            Err(err) => sentence(&err.to_string()),
        };
        div()
            .text_color(if self.loaded.preview.is_ok() {
                cx.theme().foreground
            } else {
                colors.text_secondary
            })
            .font_medium()
            .child(text)
    }

    fn render_destination(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.destination {
            Destination::Into {
                dir, name, format, ..
            } => {
                let place = if dir.as_os_str().is_empty() {
                    name.clone()
                } else {
                    format!("{name} / {}", dir.display())
                };
                let files = match format {
                    Format::Butter => ".butter files",
                    Format::Bru => ".bru files",
                    Format::OpenCollection => "OpenCollection files",
                };
                v_flex()
                    .gap_1p5()
                    .child(Self::label("Into", cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(div().truncate().child(place))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme::colors(cx).text_secondary)
                                    .child(files),
                            ),
                    )
                    .into_any_element()
            }
            Destination::New { .. } => {
                let name = self.name_text(cx);
                let folder = if name.is_empty() {
                    self.location.join("…")
                } else {
                    self.location.join(file_stem(&name))
                };
                let formats = crate::convert_dialog::FORMATS;
                let selected = formats.iter().position(|f| *f == self.format).unwrap_or(0);
                v_flex()
                    .gap_4()
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(Self::label("New collection", cx))
                            .child(ui::input(&self.name)),
                    )
                    .child(
                        v_flex().gap_1p5().child(Self::label("Folder", cx)).child(
                            h_flex()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.5))
                                        .child(display_path(&folder)),
                                )
                                .child(
                                    ui::button("choose-location")
                                        .small()
                                        .label("Change…")
                                        .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                                            Self::choose_location(window, cx);
                                        })),
                                ),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1p5()
                            .child(Self::label("File format", cx))
                            .child(
                                RadioGroup::horizontal("format")
                                    .selected_index(Some(selected))
                                    .children(formats.iter().enumerate().map(|(i, f)| {
                                        ui::radio(("format", i))
                                            .label(crate::convert_dialog::format_label(*f))
                                    }))
                                    .on_change(cx.listener(move |this, ix: &usize, _, cx| {
                                        this.format =
                                            formats.get(*ix).copied().unwrap_or(Format::Butter);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        }
    }

    fn render_report(&self, summary: &str, warnings: &[String], cx: &App) -> AnyElement {
        let theme = cx.theme();
        let notes = self.report().map_or_default(Report::notes);
        let rows = note_rows(
            &notes,
            ["Not imported", "Changed", "Left out", "Not used yet"],
            cx,
        );
        v_flex()
            .gap_3()
            .child(div().font_medium().child(summary.to_owned()))
            .children(
                warnings
                    .iter()
                    .map(|w| div().text_color(theme.danger).child(w.clone())),
            )
            .child(
                v_flex()
                    .id("report")
                    .max_h(px(320.0))
                    .overflow_y_scroll()
                    .gap_3()
                    .children(rows),
            )
            .into_any_element()
    }
}

/// A report's notes, each under its level's label (`labels` for lost,
/// changed, left out and inactive, in that order) with the places it is
/// about.
pub(crate) fn note_rows(
    notes: &[&butter_core::import::Note],
    labels: [&'static str; 4],
    cx: &App,
) -> Vec<gpui::Stateful<gpui::Div>> {
    let colors = theme::colors(cx);
    let theme = cx.theme();
    notes
        .iter()
        .enumerate()
        .map(|(i, note)| {
            let (label, color) = match note.level {
                Level::Lost => (labels[0], theme.danger),
                Level::Changed => (labels[1], theme.warning),
                Level::Skipped => (labels[2], colors.text_secondary),
                Level::Inactive => (labels[3], colors.text_secondary),
            };
            let more = note.places.len().saturating_sub(MAX_PLACES);
            v_flex()
                .id(("note", i))
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(
                            div()
                                .flex_none()
                                .w(px(96.0))
                                .text_size(px(12.0))
                                .font_medium()
                                .text_color(color)
                                .child(label),
                        )
                        .child(div().flex_1().min_w_0().child(note.message.clone())),
                )
                .children(note.places.iter().take(MAX_PLACES).map(|place| {
                    div()
                        .pl(px(104.0))
                        .truncate()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.0))
                        .text_color(colors.text_secondary)
                        .child(place.clone())
                }))
                .when(more > 0, |d| {
                    d.child(
                        div()
                            .pl(px(104.0))
                            .text_size(px(12.0))
                            .text_color(colors.text_secondary)
                            .child(format!("and {more} more")),
                    )
                })
        })
        .collect()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "37 requests in 3 folders · 2 environments", or "1 request".
fn found(import: &Import) -> String {
    let (requests, folders) = import.counts();
    let mut parts = Vec::new();
    if requests > 0 || import.environments.is_empty() {
        let mut text = plural(requests, "request", "requests");
        if folders > 0 {
            let _ = write!(text, " in {}", plural(folders, "folder", "folders"));
        }
        parts.push(text);
    }
    if !import.environments.is_empty() {
        parts.push(plural(
            import.environments.len(),
            "environment",
            "environments",
        ));
    }
    parts.join(" · ")
}

/// Sentences about what went wrong once the files were written.
fn warnings(imported: &Import, added: &butter_core::collection::Added) -> Vec<String> {
    // An update adds only the environments that aren't there yet.
    let renamed = if added.sync.is_some() {
        &[][..]
    } else {
        &imported.environments[..]
    };
    let mut out: Vec<String> = renamed
        .iter()
        .zip(&added.environments)
        .filter(|(wanted, written)| wanted.name != **written)
        .map(|(wanted, written)| {
            format!(
                "There was already an environment called {}: this one is {written}.",
                wanted.name
            )
        })
        .collect();
    out.extend(added.unstored.iter().map(|(environment, variable, err)| {
        sentence(&format!(
            "The secret {variable} of {environment} couldn't be stored: {err}"
        ))
    }));
    out.extend(
        added
            .examples_left_out
            .iter()
            .map(|(example, why)| sentence(&format!("The example {example} is left out: {why}"))),
    );
    out
}

impl Loaded {
    /// The first file's name without its extension, for names made from it.
    fn stem(&self) -> String {
        self.file_names
            .first()
            .and_then(|n| Path::new(n).file_stem())
            .map_or_else(|| "import".to_owned(), |s| s.to_string_lossy().into_owned())
    }
}

impl Focusable for ImportForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self.destination {
            Destination::New { .. } if !self.is_report() => self.name.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

impl Render for ImportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if let Stage::Report {
            summary, warnings, ..
        } = &self.stage
        {
            self.render_report(summary, warnings, cx)
        } else {
            let filters = self
                .loaded
                .overview
                .clone()
                .map(|overview| self.render_filters(&overview, cx));
            v_flex()
                .gap_4()
                .child(self.render_source(cx))
                .children(filters)
                .child(self.render_found(cx))
                .child(self.render_destination(cx))
                .into_any_element()
        };
        v_flex()
            .track_focus(&self.focus)
            .gap_4()
            .child(content)
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}

/// Opens the dialog for a file already read. `finished` runs after the
/// dialog closes, once requests were written.
pub fn open_dialog(
    loaded: Loaded,
    destination: Destination,
    window: &mut Window,
    cx: &mut App,
    finished: impl Fn(Finished, &mut Window, &mut App) + 'static,
) -> Entity<ImportForm> {
    let form = cx.new(|cx| ImportForm::new(loaded, destination, window, cx));
    let finished = std::rc::Rc::new(finished);
    window
        .subscribe(&form, cx, move |_, event: &ImportEvent, window, cx| {
            let ImportEvent::Finished(done) = event;
            window.close_dialog(cx);
            finished(done.clone(), window, cx);
        })
        .detach();
    let focus = form.focus_handle(cx);
    let dialog_form = form.clone();
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let form = dialog_form.clone();
        let (busy, report, ready) = {
            let f = form.read(cx);
            (f.busy, f.is_report(), f.loaded.preview.is_ok())
        };
        let footer = if report {
            let save = form.clone();
            let done = form.clone();
            ui::dialog::footer(cx)
                .child(ui::button("save-report").label("Save report…").on_click(
                    move |_, window, cx| {
                        save.update(cx, |f, cx| f.save_report(window, cx));
                    },
                ))
                .child(
                    ui::button("done")
                        .primary()
                        .label("Done")
                        .on_click(move |_, _, cx| done.update(cx, ImportForm::done)),
                )
        } else {
            let import = form.clone();
            ui::dialog::footer(cx)
                .child(
                    ui::button("cancel")
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    ui::button("import")
                        .debug_selector(|| "import".to_owned())
                        .primary()
                        .label("Import")
                        .loading(busy)
                        .inactive(busy || !ready)
                        .on_click(move |_, _, cx| import.update(cx, ImportForm::import)),
                )
        };
        dialog
            .title(if report { "Imported" } else { "Import" })
            .w(ui::dialog::WIDE)
            .child(form)
            .footer(footer)
    });
    window.focus(&focus, cx);
    form
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;

    use butter_core::secrets::MemoryStore;
    use gpui::{TestAppContext, VisualTestContext};

    fn har_fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/import/browser.har")
    }

    struct Fixture {
        form: Entity<ImportForm>,
        finished: Rc<RefCell<Vec<Finished>>>,
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/import")
            .join(name)
    }

    fn form<'a>(
        path: &Path,
        destination: Destination,
        cx: &'a mut TestAppContext,
    ) -> (Fixture, &'a mut VisualTestContext) {
        forms(&[path.to_path_buf()], destination, cx)
    }

    fn forms<'a>(
        paths: &[PathBuf],
        destination: Destination,
        cx: &'a mut TestAppContext,
    ) -> (Fixture, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
        });
        let loaded = load(paths).unwrap();
        let finished = Rc::new(RefCell::new(Vec::new()));
        let mut form = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let f = cx.new(|cx| {
                let mut form = ImportForm::new(loaded, destination, window, cx);
                form.use_secret_store(Arc::new(MemoryStore::new()));
                form
            });
            let seen = finished.clone();
            cx.subscribe(&f, move |_, _, ImportEvent::Finished(done), _| {
                seen.borrow_mut().push(done.clone());
            })
            .detach();
            form = Some(f.clone());
            gpui_component::Root::new(f, window, cx)
        });
        cx.run_until_parked();
        let fixture = Fixture {
            form: form.unwrap(),
            finished,
        };
        (fixture, cx)
    }

    fn counts(f: &Fixture, cx: &mut VisualTestContext) -> Option<(usize, usize)> {
        cx.read_entity(&f.form, |form, _| form.preview().ok().map(Import::counts))
    }

    #[gpui::test]
    fn a_har_file_into_a_new_collection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let destination = Destination::New {
            location: dir.path().to_path_buf(),
        };
        let (f, cx) = form(&har_fixture(), destination, cx);
        // Pages and what the page's code fetched, not scripts and pictures.
        assert_eq!(counts(&f, cx), Some((5, 2)));
        cx.update(|_, cx| {
            f.form.update(cx, |form, cx| {
                form.toggle_host("shop.test", cx);
                form.toggle_host("cdn.shop.test", cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(counts(&f, cx), Some((4, 0)), "one host left: no folders");
        cx.update(|_, cx| {
            f.form.update(cx, |form, cx| {
                form.set_format(Format::Bru);
                form.import(cx);
            });
        });
        cx.run_until_parked();
        // The archive doesn't hold the uploaded file: the report shows.
        assert!(cx.read_entity(&f.form, |form, _| form.is_report()));
        assert!(f.finished.borrow().is_empty());
        cx.update(|_, cx| f.form.update(cx, ImportForm::done));
        let root = dir.path().join("browser");
        assert_eq!(
            *f.finished.borrow(),
            [Finished {
                root: root.clone(),
                new: true,
                show: None
            }]
        );
        let collection = Collection::open(&root).unwrap();
        assert_eq!(collection.format, Format::Bru);
        assert_eq!(collection.requests().len(), 4);
    }

    #[gpui::test]
    fn a_curl_file_into_a_folder(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("api");
        Collection::create(&root, "API", Format::Butter).unwrap();
        std::fs::create_dir(root.join("users")).unwrap();
        let file = dir.path().join("call.sh");
        std::fs::write(
            &file,
            "curl https://x.test/users/7 -H 'Accept: application/json'\n",
        )
        .unwrap();
        let destination = Destination::Into {
            root: root.clone(),
            dir: PathBuf::from("users"),
            name: "API".to_owned(),
            format: Format::Butter,
        };
        let (f, cx) = form(&file, destination, cx);
        assert_eq!(counts(&f, cx), Some((1, 0)));
        cx.update(|_, cx| f.form.update(cx, ImportForm::import));
        cx.run_until_parked();
        // Nothing to report: it finishes straight away, showing the request.
        assert_eq!(
            *f.finished.borrow(),
            [Finished {
                root: root.clone(),
                new: false,
                show: Some(root.join("users/get-users-7.butter"))
            }]
        );
    }

    #[gpui::test]
    fn a_new_collection_needs_a_name_and_a_free_folder(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("call.txt");
        std::fs::write(&file, "curl https://x.test/").unwrap();
        std::fs::create_dir(dir.path().join("call")).unwrap();
        std::fs::write(dir.path().join("call/notes.txt"), "x").unwrap();
        let destination = Destination::New {
            location: dir.path().to_path_buf(),
        };
        let (f, cx) = form(&file, destination, cx);
        cx.update(|_, cx| f.form.update(cx, ImportForm::import));
        cx.run_until_parked();
        let error = cx.read_entity(&f.form, |form, _| form.error().map(str::to_owned));
        assert!(
            error
                .as_deref()
                .is_some_and(|e| e.ends_with("already has files in it.")),
            "{error:?}"
        );
        assert!(f.finished.borrow().is_empty());
    }

    #[test]
    fn files_that_cant_be_imported_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, "hello").unwrap();
        let Err(message) = load(&[text]) else {
            panic!()
        };
        assert_eq!(
            message,
            "notes.txt isn't something Butter can import: it isn't a cURL command, a HAR file, or a collection, environment or workspace export."
        );
        let binary = dir.path().join("logo.png");
        std::fs::write(&binary, [0x89, 0x50, 0xff, 0xfe]).unwrap();
        let Err(message) = load(&[binary]) else {
            panic!()
        };
        assert_eq!(message, "logo.png isn't text, so it can't be imported.");
        let Err(message) = load(&[dir.path().join("gone.har")]) else {
            panic!()
        };
        assert!(message.starts_with("Couldn't read gone.har:"), "{message}");
    }

    #[gpui::test]
    fn a_collection_file_with_its_environment(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let destination = Destination::New {
            location: dir.path().to_path_buf(),
        };
        let paths = [fixture("collection-v21.json"), fixture("environment.json")];
        let (f, cx) = forms(&paths, destination, cx);
        assert_eq!(counts(&f, cx), Some((12, 1)));
        // Named after the collection, not the file.
        let name = cx.read_entity(&f.form, ImportForm::name_text);
        assert_eq!(name, "Shop API");
        cx.update(|_, cx| f.form.update(cx, ImportForm::import));
        cx.run_until_parked();
        assert!(cx.read_entity(&f.form, |form, _| form.is_report()));
        cx.update(|_, cx| f.form.update(cx, ImportForm::done));
        let root = dir.path().join("shop-api");
        assert_eq!(f.finished.borrow()[0].root, root);
        let collection = Collection::open(&root).unwrap();
        assert_eq!(collection.name, "Shop API");
        assert_eq!(collection.requests().len(), 12);
        assert_eq!(collection.environments[0].name, "Development");
        assert!(collection.defaults.script_pre_request.is_some());
    }

    #[gpui::test]
    fn a_workspace_into_an_open_collection_gets_a_folder(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("mine");
        Collection::create(&root, "Mine", Format::Bru).unwrap();
        Collection::open(&root)
            .unwrap()
            .create_environment("Local")
            .unwrap();
        let destination = Destination::Into {
            root: root.clone(),
            dir: PathBuf::new(),
            name: "Mine".to_owned(),
            format: Format::Bru,
        };
        let (f, cx) = form(&fixture("workspace-v5.yaml"), destination, cx);
        cx.update(|_, cx| f.form.update(cx, ImportForm::import));
        cx.run_until_parked();
        let warnings = cx.read_entity(&f.form, |form, _| match &form.stage {
            Stage::Report { warnings, .. } => warnings.clone(),
            Stage::Preview => Vec::new(),
        });
        assert_eq!(
            warnings,
            ["There was already an environment called Local: this one is Local 2."]
        );
        let collection = Collection::open(&root).unwrap();
        assert_eq!(collection.name, "Mine");
        let names: Vec<&str> = collection
            .environments
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, ["Local", "Local 2", "Production"]);
        let (parents, _) = &collection.requests()[0];
        assert_eq!(parents[0].name, "Shop");
    }

    #[test]
    fn har_files_are_imported_on_their_own() {
        let Err(message) = load(&[har_fixture(), fixture("environment.json")]) else {
            panic!()
        };
        assert_eq!(message, "browser.har is a HAR file: import it on its own.");
    }

    #[gpui::test]
    fn a_newer_api_description_updates_the_collection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        Collection::create(&root, "Shop", Format::Butter).unwrap();
        let spec = std::fs::read_to_string(fixture("openapi-3.1.yaml")).unwrap();
        let first = import::read(&spec, &Options::default()).unwrap();
        Collection::open(&root)
            .unwrap()
            .add_import(
                Path::new(""),
                &first,
                ImportSettings::Collection,
                &MemoryStore::new(),
            )
            .unwrap();
        let newer = dir.path().join("newer.yaml");
        std::fs::write(
            &newer,
            spec.replace(
                "  /login:\n",
                "  /ping:\n    get:\n      summary: Ping\n  /login:\n",
            ),
        )
        .unwrap();
        let destination = Destination::Into {
            root: root.clone(),
            dir: PathBuf::new(),
            name: "Shop".to_owned(),
            format: Format::Butter,
        };
        let (f, cx) = form(&newer, destination, cx);
        cx.update(|_, cx| f.form.update(cx, ImportForm::import));
        cx.run_until_parked();
        let (summary, notes) = cx.read_entity(&f.form, |form, _| match &form.stage {
            Stage::Report {
                summary, report, ..
            } => (summary.clone(), report.notes().len()),
            Stage::Preview => panic!("no report"),
        });
        assert_eq!(
            summary,
            "Updated Shop from an OpenAPI 3.1 description: 1 request added; 8 requests already there."
        );
        // The two environments, already there.
        assert_eq!(notes, 2);
        assert!(root.join("ping/ping.butter").is_file());
        // Responses can be compared with it from now on.
        let settings = std::fs::read_to_string(root.join("collection.butter")).unwrap();
        assert!(
            settings.contains("specification = \"../newer.yaml\"\n"),
            "{settings}"
        );
    }
}
