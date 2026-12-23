//! The Export dialog: the open collection, or a folder of it, out to another
//! format, with what the format can't hold shown before anything is
//! written.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::Collection;
use butter_core::export::{self, Format, Options};
use butter_core::import::Report;
use butter_core::secrets::{self, MemoryStore, SecretStore};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window,
    div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::radio::{Radio, RadioGroup};
use gpui_component::{
    ActiveTheme as _, Disableable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::import_dialog::note_rows;
use crate::paths::display_path;
use crate::sidebar::sentence;
use crate::theme;
use crate::workspace::plural;

/// The stores secrets come from and go to.
type Stores = (Arc<dyn SecretStore>, Arc<dyn SecretStore>);

/// The formats, in the order the dialog offers them.
const FORMATS: [Format; 5] = [
    Format::OpenApi,
    Format::Collection,
    Format::Workspace,
    Format::OpenCollection,
    Format::Bru,
];

pub enum ExportEvent {
    Exported(Done),
}

/// What an export wrote, for the workspace to show.
#[derive(Debug, Clone)]
pub struct Done {
    /// The file or folder written.
    pub path: PathBuf,
    /// Problems after writing, as sentences: secrets that couldn't be
    /// stored, requests that didn't read back the same.
    pub warnings: Vec<String>,
}

/// What exporting would write.
struct Preview {
    counts: (usize, usize),
    /// `None` for a collection in a folder, whose report comes once the
    /// files are written.
    report: Option<Report>,
}

pub struct ExportForm {
    root: PathBuf,
    /// The folder exported, relative to the collection; `None` for all.
    folder: Option<PathBuf>,
    format: Format,
    include_secrets: bool,
    preview: Option<Result<Preview, String>>,
    generation: u64,
    busy: bool,
    error: Option<String>,
    /// The stores secrets come from and go to; the collections' own unless
    /// set.
    stores: Option<Stores>,
    focus: FocusHandle,
}

impl EventEmitter<ExportEvent> for ExportForm {}

impl ExportForm {
    pub fn new(root: PathBuf, folder: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            root,
            folder: folder.filter(|f| !f.as_os_str().is_empty()),
            format: Format::OpenApi,
            include_secrets: false,
            preview: None,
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

    fn set_format(&mut self, format: Format, cx: &mut Context<Self>) {
        if self.format != format {
            self.format = format;
            self.work_out(cx);
        }
    }

    fn set_include_secrets(&mut self, include: bool, cx: &mut Context<Self>) {
        if self.include_secrets != include {
            self.include_secrets = include;
            self.work_out(cx);
        }
    }

    /// The store secret values are read from.
    fn source_store(root: &Path, include: bool, stores: Option<&Stores>) -> Arc<dyn SecretStore> {
        match stores {
            Some((from, _)) => Arc::clone(from),
            None if include => Arc::from(secrets::open(root)),
            None => Arc::new(MemoryStore::new()),
        }
    }

    /// Works out what the export holds, off the UI thread.
    fn work_out(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.preview = None;
        self.error = None;
        cx.notify();
        let root = self.root.clone();
        let folder = self.folder.clone();
        let format = self.format;
        let include = self.include_secrets;
        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let preview = cx
                .background_spawn(async move {
                    let collection =
                        Collection::open(&root).map_err(|e| sentence(&e.to_string()))?;
                    if format.collection_format().is_some() {
                        let counts = export::counts(&collection, folder.as_deref())
                            .map_err(|e| sentence(&e.to_string()))?;
                        return Ok(Preview {
                            counts,
                            report: None,
                        });
                    }
                    let store = Self::source_store(&root, include, stores.as_ref());
                    let options = Options {
                        include_secrets: include,
                        ..Options::new(format)
                    };
                    let exported =
                        export::export(&collection, folder.as_deref(), &options, store.as_ref())
                            .map_err(|e| sentence(&e.to_string()))?;
                    Ok(Preview {
                        counts: exported.counts,
                        report: Some(exported.report),
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.preview = Some(preview);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn ready(&self) -> bool {
        !self.busy && matches!(self.preview, Some(Ok(_)))
    }

    /// What the export is called: the collection's folder name, or the
    /// folder's.
    fn base_name(&self) -> String {
        self.folder
            .as_deref()
            .unwrap_or(&self.root)
            .file_name()
            .map_or_else(|| "export".to_owned(), |n| n.to_string_lossy().into_owned())
    }

    /// The name the save prompt suggests.
    fn suggested_name(&self) -> String {
        let base = self.base_name();
        match self.format.extension() {
            Some(extension) => format!("{base}.{extension}"),
            None => format!("{base}-{}", self.format.key()),
        }
    }

    /// Asks where to write, then writes.
    pub fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let directory = self
            .root
            .parent()
            .map_or_else(|| self.root.clone(), Path::to_path_buf);
        let picked = cx.prompt_for_new_path(&directory, Some(&self.suggested_name()));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = picked.await {
                this.update(cx, |this, cx| this.export_to(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Writes the export to `path`: a file, or for a collection in a
    /// folder a new or empty folder.
    pub fn export_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let root = self.root.clone();
        let folder = self.folder.clone();
        let format = self.format;
        let include = self.include_secrets;
        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    write(
                        &root,
                        folder.as_deref(),
                        format,
                        include,
                        stores.as_ref(),
                        &path,
                    )
                    .map(|warnings| Done { path, warnings })
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(done) => cx.emit(ExportEvent::Exported(done)),
                    Err(message) => this.error = Some(message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn summary(&self) -> Option<String> {
        let Some(Ok(preview)) = &self.preview else {
            return None;
        };
        let (requests, folders) = preview.counts;
        let mut text = plural(requests, "request", "requests");
        if folders > 0 {
            let _ = write!(text, " in {}", plural(folders, "folder", "folders"));
        }
        Some(format!("{text} to export."))
    }

    fn title(&self) -> String {
        match &self.folder {
            Some(folder) => format!("Export {}/", display_path(folder)),
            None => "Export the collection".to_owned(),
        }
    }
}

/// Writes the export, returning problems found after writing.
fn write(
    root: &Path,
    folder: Option<&Path>,
    format: Format,
    include: bool,
    stores: Option<&Stores>,
    path: &Path,
) -> Result<Vec<String>, String> {
    let collection = Collection::open(root).map_err(|e| sentence(&e.to_string()))?;
    let from = ExportForm::source_store(root, include, stores);
    let io = |path: &Path, err: std::io::Error| sentence(&format!("{}: {err}", path.display()));
    if format.collection_format().is_some() {
        // The new collection's store is found by its folder's real path, so
        // the folder must be there first.
        let made = !path.exists();
        std::fs::create_dir_all(path).map_err(|e| io(path, e))?;
        let to: Arc<dyn SecretStore> = match stores {
            Some((_, to)) => Arc::clone(to),
            None => Arc::from(secrets::open(path)),
        };
        let exported = export::export_folder(
            &collection,
            folder,
            path,
            format,
            include,
            from.as_ref(),
            to.as_ref(),
        )
        .map_err(|e| {
            if made {
                let _ = std::fs::remove_dir_all(path);
            }
            sentence(&e.to_string())
        })?;
        let mut warnings: Vec<String> = exported
            .unstored
            .iter()
            .map(|(environment, variable)| {
                format!("The secret {variable} of {environment} couldn't be stored.")
            })
            .collect();
        let lost = exported
            .report
            .notes()
            .into_iter()
            .filter(|n| n.level == butter_core::import::Level::Lost)
            .count();
        if lost > 0 {
            warnings.push(format!(
                "{} couldn't go into the {format}.",
                plural(lost, "thing", "things")
            ));
        }
        return Ok(warnings);
    }
    let options = Options {
        include_secrets: include,
        json: path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json")),
        ..Options::new(format)
    };
    let exported = export::export(&collection, folder, &options, from.as_ref())
        .map_err(|e| sentence(&e.to_string()))?;
    std::fs::write(path, &exported.text).map_err(|e| io(path, e))?;
    for (environment, text) in &exported.environment_files {
        let beside = export::environment_path(path, environment);
        std::fs::write(&beside, text).map_err(|e| io(&beside, e))?;
    }
    Ok(Vec::new())
}

impl Focusable for ExportForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A format's name as a choice: capitalized.
fn choice(format: Format) -> String {
    let label = format.label();
    let mut chars = label.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

impl Render for ExportForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let label = |text: &'static str| {
            div()
                .text_size(px(12.0))
                .font_medium()
                .text_color(colors.text_secondary)
                .child(text)
        };
        let selected = FORMATS.iter().position(|f| *f == self.format);
        let notes = match &self.preview {
            Some(Ok(Preview {
                report: Some(report),
                ..
            })) => report.notes(),
            _ => Vec::new(),
        };
        let rows = note_rows(
            &notes,
            ["Not exported", "Changed", "Left out", "Kept, not used"],
            cx,
        );
        let error = match &self.preview {
            Some(Err(message)) => Some(message.clone()),
            _ => self.error.clone(),
        };
        let plain_text = self.include_secrets && self.format.collection_format().is_none();
        v_flex()
            .gap_4()
            .track_focus(&self.focus)
            .child(
                v_flex().gap_1p5().child(label("Format")).child(
                    FORMATS
                        .iter()
                        .fold(RadioGroup::vertical("format"), |group, format| {
                            group.child(Radio::new(format.key()).label(choice(*format)))
                        })
                        .selected_index(selected)
                        .on_change(cx.listener(|this, ix: &usize, _, cx| {
                            if let Some(format) = FORMATS.get(*ix) {
                                this.set_format(*format, cx);
                            }
                        })),
                ),
            )
            .child(
                Checkbox::new("include-secrets")
                    .label("Include secret values")
                    .checked(self.include_secrets)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.set_include_secrets(*checked, cx);
                    })),
            )
            .when(plain_text, |d| {
                d.child(
                    div()
                        .text_color(cx.theme().warning)
                        .child("Secret values go into the file as plain text."),
                )
            })
            .when_some(self.summary(), |d, summary| {
                d.child(div().font_medium().child(summary))
            })
            .when(self.preview.is_none(), |d| {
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
                        .max_h(px(260.0))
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

/// Opens the form in a dialog. `exported` runs once the export is written
/// and the dialog closed.
pub fn open_dialog(
    root: PathBuf,
    folder: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
    exported: impl Fn(Done, &mut Window, &mut App) + 'static,
) -> Entity<ExportForm> {
    let form = cx.new(|cx| ExportForm::new(root, folder, cx));
    let exported = std::rc::Rc::new(exported);
    window
        .subscribe(&form, cx, move |_, event: &ExportEvent, window, cx| {
            let ExportEvent::Exported(done) = event;
            window.close_dialog(cx);
            exported(done.clone(), window, cx);
        })
        .detach();
    let focus = form.focus_handle(cx);
    let dialog_form = form.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let form = dialog_form.clone();
        let (busy, ready, title) = {
            let f = form.read(cx);
            (f.busy, f.ready(), f.title())
        };
        let export = form.clone();
        dialog.title(title).w(px(560.0)).child(form).footer(
            h_flex()
                .w_full()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("cancel")
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("export")
                        .primary()
                        .label("Export…")
                        .loading(busy)
                        .disabled(!ready)
                        .on_click(move |_, window, cx| {
                            export.update(cx, |form, cx| form.export(window, cx));
                        }),
                ),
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

    use gpui::{TestAppContext, VisualTestContext};

    struct Fixture {
        dir: tempfile::TempDir,
        root: PathBuf,
        form: Entity<ExportForm>,
        done: Rc<RefCell<Vec<Done>>>,
        to: Arc<MemoryStore>,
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

    fn form<'a>(
        folder: Option<&str>,
        cx: &'a mut TestAppContext,
    ) -> (Fixture, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("shop");
        copy(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../butter-core/tests/fixtures/collections/shop-butter"),
            &root,
        );
        let from = Arc::new(MemoryStore::new());
        from.set("Staging", "password", "s3cret-value").unwrap();
        let to = Arc::new(MemoryStore::new());
        let done = Rc::new(RefCell::new(Vec::new()));
        let mut form = None;
        let stores = (
            from as Arc<dyn SecretStore>,
            Arc::clone(&to) as Arc<dyn SecretStore>,
        );
        let (_, cx) = cx.add_window_view(|window, cx| {
            let f = cx.new(|cx| {
                let mut form = ExportForm::new(root.clone(), folder.map(PathBuf::from), cx);
                form.use_secret_stores(stores.0.clone(), stores.1.clone());
                form
            });
            let seen = done.clone();
            cx.subscribe(&f, move |_, _, ExportEvent::Exported(d), _| {
                seen.borrow_mut().push(d.clone());
            })
            .detach();
            form = Some(f.clone());
            gpui_component::Root::new(f, window, cx)
        });
        cx.run_until_parked();
        let fixture = Fixture {
            dir,
            root,
            form: form.unwrap(),
            done,
            to,
        };
        (fixture, cx)
    }

    #[gpui::test]
    fn an_openapi_description_is_written_after_its_report_is_shown(cx: &mut TestAppContext) {
        let (f, cx) = form(None, cx);
        let (summary, notes, name) = cx.read_entity(&f.form, |form, _| {
            let notes = match &form.preview {
                Some(Ok(Preview {
                    report: Some(r), ..
                })) => r.notes().len(),
                _ => 0,
            };
            (form.summary(), notes, form.suggested_name())
        });
        assert_eq!(
            summary.as_deref(),
            Some("5 requests in 3 folders to export.")
        );
        assert!(notes > 0);
        assert_eq!(name, "shop.yaml");
        let out = f.dir.path().join("shop.yaml");
        cx.update(|_, cx| {
            f.form
                .update(cx, |form, cx| form.export_to(out.clone(), cx));
        });
        cx.run_until_parked();
        assert_eq!(f.done.borrow().len(), 1);
        assert_eq!(f.done.borrow()[0].path, out);
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.starts_with("openapi: 3.1.0\n"), "{text}");
    }

    #[gpui::test]
    fn a_folder_goes_to_a_collection_file_with_its_secrets_when_asked(cx: &mut TestAppContext) {
        let (f, cx) = form(Some("orders"), cx);
        cx.update(|_, cx| {
            f.form.update(cx, |form, cx| {
                form.set_format(Format::Collection, cx);
                form.set_include_secrets(true, cx);
            });
        });
        cx.run_until_parked();
        let (title, name, summary) = cx.read_entity(&f.form, |form, _| {
            (form.title(), form.suggested_name(), form.summary())
        });
        assert_eq!(title, "Export orders/");
        assert_eq!(name, "orders.json");
        assert_eq!(
            summary.as_deref(),
            Some("3 requests in 1 folder to export.")
        );
        let out = f.dir.path().join("orders.json");
        cx.update(|_, cx| {
            f.form
                .update(cx, |form, cx| form.export_to(out.clone(), cx));
        });
        cx.run_until_parked();
        let staging =
            std::fs::read_to_string(f.dir.path().join("orders.Staging.environment.json")).unwrap();
        assert!(staging.contains("s3cret-value"), "{staging}");
    }

    #[gpui::test]
    fn bru_files_go_into_a_new_folder(cx: &mut TestAppContext) {
        let (f, cx) = form(None, cx);
        cx.update(|_, cx| {
            f.form.update(cx, |form, cx| {
                form.set_format(Format::Bru, cx);
                form.set_include_secrets(true, cx);
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.read_entity(&f.form, |form, _| form.suggested_name()),
            "shop-bru"
        );
        let out = f.dir.path().join("shop-bru");
        cx.update(|_, cx| {
            f.form
                .update(cx, |form, cx| form.export_to(out.clone(), cx));
        });
        cx.run_until_parked();
        assert_eq!(f.done.borrow()[0].warnings, Vec::<String>::new());
        assert!(out.join("collection.bru").is_file());
        assert_eq!(
            f.to.get("Staging", "password").unwrap().as_deref(),
            Some("s3cret-value")
        );
        assert!(Collection::open(&f.root).is_ok());
    }
}
