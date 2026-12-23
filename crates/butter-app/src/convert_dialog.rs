//! The Convert dialog: the open collection in the other file format, in
//! its own folder or a new one, with what changes shown before anything is
//! written.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Conversion, Converted, Format, format_name};
use butter_core::secrets::{self, SecretStore};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::radio::{Radio, RadioGroup};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    v_flex,
};

use crate::import_dialog::note_rows;
use crate::paths::display_path;
use crate::sidebar::sentence;
use crate::theme;
use crate::workspace::plural;

pub enum ConvertEvent {
    Converted(Done),
}

/// What a conversion did, for the workspace to show.
#[derive(Debug, Clone)]
pub struct Done {
    /// The converted collection's folder.
    pub root: PathBuf,
    pub in_place: bool,
    /// Secrets that couldn't be copied into the new folder, as sentences.
    pub warnings: Vec<String>,
}

/// Every format a collection can be stored in, in the order they are
/// offered.
pub const FORMATS: [Format; 3] = [Format::Butter, Format::Bru, Format::OpenCollection];

/// The formats a collection in `format` can convert to; the first is
/// chosen to begin with.
pub fn targets(format: Format) -> Vec<Format> {
    FORMATS.into_iter().filter(|f| *f != format).collect()
}

/// A format's label in a format choice.
pub fn format_label(format: Format) -> &'static str {
    match format {
        Format::Butter => ".butter",
        Format::Bru => ".bru",
        Format::OpenCollection => "OpenCollection",
    }
}

/// Where the converted collection goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Here,
    /// A new folder, in this one.
    NewFolder(PathBuf),
}

pub struct ConvertForm {
    /// The collection's folder: it is read again when the dialog opens, so
    /// edits saved just before are in.
    root: PathBuf,
    /// The formats it can convert to, and the one chosen.
    targets: Vec<Format>,
    to: Format,
    place: Place,
    /// The folder a new folder goes in.
    location: PathBuf,
    /// What converting would do: `None` while it is worked out.
    plan: Option<Result<Conversion, String>>,
    generation: u64,
    busy: bool,
    error: Option<String>,
    /// The stores secrets are copied between; the collections' own unless set.
    stores: Option<(Arc<dyn SecretStore>, Arc<dyn SecretStore>)>,
    focus: FocusHandle,
}

impl EventEmitter<ConvertEvent> for ConvertForm {}

impl ConvertForm {
    pub fn new(root: PathBuf, from: Format, cx: &mut Context<Self>) -> Self {
        let location = root
            .parent()
            .map_or_else(|| root.clone(), Path::to_path_buf);
        let targets = targets(from);
        let mut this = Self {
            to: targets[0],
            targets,
            root,
            place: Place::Here,
            location,
            plan: None,
            generation: 0,
            busy: false,
            error: None,
            stores: None,
            focus: cx.focus_handle(),
        };
        this.work_out(cx);
        this
    }

    #[cfg(test)]
    pub fn use_secret_stores(&mut self, from: Arc<dyn SecretStore>, to: Arc<dyn SecretStore>) {
        self.stores = Some((from, to));
    }

    /// The new folder's path: in `location`, named after the collection's
    /// folder and the new format, and not taken.
    fn new_folder(&self) -> PathBuf {
        let base = self.root.file_name().map_or_else(
            || "collection".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let stem = format!("{base}-{}", self.to.extension());
        let mut n = 1;
        loop {
            let name = if n == 1 {
                stem.clone()
            } else {
                format!("{stem}-{n}")
            };
            let path = self.location.join(name);
            if !path.exists() || n > 99 {
                return path;
            }
            n += 1;
        }
    }

    /// Chooses the format to convert to. A new folder chosen for the old
    /// format is named again for the new one.
    pub fn set_format(&mut self, to: Format, cx: &mut Context<Self>) {
        if self.to == to {
            return;
        }
        let named = matches!(&self.place, Place::NewFolder(path) if *path == self.new_folder());
        self.to = to;
        if named {
            self.place = Place::NewFolder(self.new_folder());
        }
        self.work_out(cx);
    }

    fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.place != place {
            self.place = place;
            self.work_out(cx);
        }
    }

    /// Works out the conversion again, off the UI thread.
    fn work_out(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.plan = None;
        self.error = None;
        cx.notify();
        let root = self.root.clone();
        let to = self.to;
        let into = match &self.place {
            Place::Here => None,
            Place::NewFolder(path) => Some(path.clone()),
        };
        cx.spawn(async move |this, cx| {
            let plan = cx
                .background_spawn(async move {
                    let collection =
                        Collection::open(&root).map_err(|e| sentence(&e.to_string()))?;
                    collection
                        .convert(to, into.as_deref())
                        .map_err(|e| sentence(&e.to_string()))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.plan = Some(plan);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn ready(&self) -> bool {
        !self.busy && matches!(self.plan, Some(Ok(_)))
    }

    /// Whether something can't be carried over.
    fn loses(&self) -> bool {
        matches!(&self.plan, Some(Ok(plan)) if !plan.report.is_complete())
    }

    /// Writes the converted collection.
    pub fn convert(&mut self, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let Some(Ok(plan)) = self.plan.take() else {
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let (plan, result) = cx
                .background_spawn(async move {
                    let result = apply(&plan, stores);
                    (plan, result)
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(done) => {
                        let warnings = done
                            .unstored
                            .iter()
                            .map(|(environment, name, err)| {
                                sentence(&format!(
                                    "The secret {name} of {environment} couldn't be copied: {err}"
                                ))
                            })
                            .collect();
                        cx.emit(ConvertEvent::Converted(Done {
                            root: plan.target.clone(),
                            in_place: plan.in_place(),
                            warnings,
                        }));
                    }
                    Err(message) => this.error = Some(message),
                }
                this.plan = Some(Ok(plan));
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
                    let folder = this.new_folder();
                    this.place = Place::Here;
                    this.set_place(Place::NewFolder(folder), cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn summary(&self) -> Option<String> {
        let Some(Ok(plan)) = &self.plan else {
            return None;
        };
        let written = plural(plan.written().count(), "file", "files");
        Some(if plan.in_place() {
            format!(
                "{written} to write in {}, in place of {}.",
                format_name(plan.to),
                plural(plan.replaced().len(), "old one", "old ones")
            )
        } else {
            format!(
                "{written} to write, {} and the secrets to copy. This collection stays as it is.",
                plural(plan.copied().len(), "other file", "other files")
            )
        })
    }
}

/// Writes the conversion, with secrets going between the collections'
/// stores (or `stores`, when set).
fn apply(
    plan: &Conversion,
    stores: Option<(Arc<dyn SecretStore>, Arc<dyn SecretStore>)>,
) -> Result<Converted, String> {
    if !plan.in_place() {
        // The store is found by the folder's real path, so it must exist.
        std::fs::create_dir_all(&plan.target)
            .map_err(|e| sentence(&format!("{}: {e}", plan.target.display())))?;
    }
    let (from, to) = stores.unwrap_or_else(|| {
        (
            Arc::from(secrets::open(&plan.source)),
            Arc::from(secrets::open(&plan.target)),
        )
    });
    plan.apply(from.as_ref(), to.as_ref())
        .map_err(|e| sentence(&e.to_string()))
}

impl Focusable for ConvertForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ConvertForm {
    /// The choice of format to convert to.
    fn render_formats(&self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.targets.iter().position(|f| *f == self.to).unwrap_or(0);
        RadioGroup::horizontal("format")
            .selected_index(Some(selected))
            .children(
                self.targets
                    .iter()
                    .enumerate()
                    .map(|(i, f)| Radio::new(("format", i)).label(format_label(*f))),
            )
            .on_change(cx.listener(|this, ix: &usize, _, cx| {
                if let Some(to) = this.targets.get(*ix).copied() {
                    this.set_format(to, cx);
                }
            }))
            .into_any_element()
    }
}

impl Render for ConvertForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let formats = self.render_formats(cx);
        let colors = theme::colors(cx);
        let label = |text: &'static str| {
            div()
                .text_size(px(12.0))
                .font_medium()
                .text_color(colors.text_secondary)
                .child(text)
        };
        let (selected, folder): (usize, Option<PathBuf>) = match &self.place {
            Place::Here => (0, None),
            Place::NewFolder(path) => (1, Some(path.clone())),
        };
        let notes = match &self.plan {
            Some(Ok(plan)) => plan.report.notes(),
            _ => Vec::new(),
        };
        let rows = note_rows(
            &notes,
            ["Not carried over", "Changed", "Left out", "Kept, not used"],
            cx,
        );
        let error = match &self.plan {
            Some(Err(message)) => Some(message.clone()),
            _ => self.error.clone(),
        };
        v_flex()
            .gap_4()
            .track_focus(&self.focus)
            .child(v_flex().gap_1p5().child(label("To")).child(formats))
            .child(
                v_flex().gap_1p5().child(label("Where")).child(
                    RadioGroup::vertical("place")
                        .selected_index(Some(selected))
                        .child(Radio::new("here").label(format!("In {}", display_path(&self.root))))
                        .child(Radio::new("new-folder").label("In a new folder"))
                        .on_change(cx.listener(|this, ix: &usize, _, cx| {
                            let place = if *ix == 1 {
                                Place::NewFolder(this.new_folder())
                            } else {
                                Place::Here
                            };
                            this.set_place(place, cx);
                        })),
                ),
            )
            .when_some(folder, |d, folder| {
                d.child(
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
                            Button::new("choose-location")
                                .small()
                                .label("Change…")
                                .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                                    Self::choose_location(window, cx);
                                })),
                        ),
                )
            })
            .when_some(self.summary(), |d, summary| {
                d.child(div().font_medium().child(summary))
            })
            .when(self.plan.is_none(), |d| {
                d.child(
                    div()
                        .text_color(colors.text_secondary)
                        .child("Reading the collection…"),
                )
            })
            .when(!rows.is_empty(), |d| {
                d.child(
                    v_flex()
                        .id("report")
                        .max_h(px(280.0))
                        .overflow_y_scroll()
                        .gap_3()
                        .children(rows),
                )
            })
            .when_some(error, |d, error| {
                d.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}

/// Opens the form in a dialog. `converted` runs once the collection is
/// converted and the dialog closed.
pub fn open_dialog(
    root: PathBuf,
    from: Format,
    window: &mut Window,
    cx: &mut App,
    converted: impl Fn(Done, &mut Window, &mut App) + 'static,
) -> Entity<ConvertForm> {
    let form = cx.new(|cx| ConvertForm::new(root, from, cx));
    let converted = std::rc::Rc::new(converted);
    window
        .subscribe(&form, cx, move |_, event: &ConvertEvent, window, cx| {
            let ConvertEvent::Converted(done) = event;
            window.close_dialog(cx);
            converted(done.clone(), window, cx);
        })
        .detach();
    let focus = form.focus_handle(cx);
    let dialog_form = form.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let form = dialog_form.clone();
        let (busy, ready, loses) = {
            let f = form.read(cx);
            (f.busy, f.ready(), f.loses())
        };
        let convert = form.clone();
        let button = Button::new("convert")
            .label(if loses { "Convert anyway" } else { "Convert" })
            .loading(busy)
            .disabled(!ready)
            .on_click(move |_, _, cx| convert.update(cx, ConvertForm::convert));
        let button = if loses {
            button.danger()
        } else {
            button.primary()
        };
        let to = form.read(cx).to;
        dialog
            .title(format!("Convert to {}", format_name(to)))
            .w(px(560.0))
            .child(form)
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(button),
            )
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

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        form: Entity<ConvertForm>,
        done: Rc<RefCell<Vec<Done>>>,
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    fn form<'a>(fixture: &str, cx: &'a mut TestAppContext) -> (Fixture, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../butter-core/tests/fixtures/collections")
                .join(fixture),
            &root,
        );
        let from = Collection::open(&root).unwrap().format;
        let done = Rc::new(RefCell::new(Vec::new()));
        let mut form = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let f = cx.new(|cx| {
                let mut form = ConvertForm::new(root.clone(), from, cx);
                form.use_secret_stores(Arc::new(MemoryStore::new()), Arc::new(MemoryStore::new()));
                form
            });
            let seen = done.clone();
            cx.subscribe(&f, move |_, _, ConvertEvent::Converted(d), _| {
                seen.borrow_mut().push(d.clone());
            })
            .detach();
            form = Some(f.clone());
            gpui_component::Root::new(f, window, cx)
        });
        cx.run_until_parked();
        let fixture = Fixture {
            _dir: dir,
            root,
            form: form.unwrap(),
            done,
        };
        (fixture, cx)
    }

    #[gpui::test]
    fn converts_in_place(cx: &mut TestAppContext) {
        let (f, cx) = form("shop", cx);
        let summary = cx.read_entity(&f.form, |form, _| form.summary());
        assert_eq!(
            summary.as_deref(),
            Some("10 files to write in Butter's format, in place of 11 old ones.")
        );
        assert!(cx.read_entity(&f.form, |form, _| !form.loses()));
        cx.update(|_, cx| f.form.update(cx, ConvertForm::convert));
        cx.run_until_parked();
        let done = f.done.borrow();
        assert_eq!(done.len(), 1);
        assert!(done[0].in_place);
        assert_eq!(done[0].root, f.root);
        assert_eq!(Collection::open(&f.root).unwrap().format, Format::Butter);
    }

    #[gpui::test]
    fn converts_into_a_new_folder(cx: &mut TestAppContext) {
        let (f, cx) = form("shop-butter", cx);
        cx.update(|_, cx| {
            f.form.update(cx, |form, cx| {
                let folder = form.new_folder();
                form.set_place(Place::NewFolder(folder), cx);
            });
        });
        cx.run_until_parked();
        let summary = cx.read_entity(&f.form, |form, _| form.summary());
        assert_eq!(
            summary.as_deref(),
            Some(
                "11 files to write, 1 other file and the secrets to copy. This collection stays as it is."
            )
        );
        // The comments the .butter files have are noted.
        let notes = cx.read_entity(&f.form, |form, _| match &form.plan {
            Some(Ok(plan)) => plan.report.notes().len(),
            _ => 0,
        });
        assert_eq!(notes, 2);
        cx.update(|_, cx| f.form.update(cx, ConvertForm::convert));
        cx.run_until_parked();
        let target = f.root.with_file_name("shop-bru");
        assert_eq!(f.done.borrow()[0].root, target);
        assert!(!f.done.borrow()[0].in_place);
        assert_eq!(Collection::open(&target).unwrap().format, Format::Bru);
        assert_eq!(Collection::open(&f.root).unwrap().format, Format::Butter);
    }

    #[gpui::test]
    fn a_loss_asks_to_convert_anyway(cx: &mut TestAppContext) {
        let (f, cx) = form("shop", cx);
        let health = f.root.join("health.bru");
        let text = std::fs::read_to_string(&health).unwrap();
        std::fs::write(&health, format!("{text}\nexample {{\n  name: Fine\n}}\n")).unwrap();
        cx.update(|_, cx| {
            f.form.update(cx, ConvertForm::work_out);
        });
        cx.run_until_parked();
        assert!(cx.read_entity(&f.form, |form, _| form.loses()));
    }
}
