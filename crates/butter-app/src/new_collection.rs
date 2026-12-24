//! The New collection form: a name, where to put it, and the file format.
//!
//! The collection goes in a new folder named after it (`My API` becomes
//! `my-api`) inside the chosen location.

use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Format, file_stem};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::radio::RadioGroup;
use gpui_component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::paths::display_path;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui::{self, Inactive as _};

pub enum NewCollectionEvent {
    /// The collection was made in this folder.
    Created(PathBuf),
}

pub struct NewCollection {
    name: Entity<InputState>,
    /// The folder the collection's own folder goes in.
    location: PathBuf,
    format: Format,
    error: Option<String>,
    /// The name as last seen, to tell a real change from Enter.
    last_name: String,
    busy: bool,
    _subscription: Subscription,
}

impl EventEmitter<NewCollectionEvent> for NewCollection {}

impl NewCollection {
    pub fn new(location: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("My API"));
        let subscription = cx.subscribe_in(&name, window, |this, _, event, _, cx| match event {
            // The field also reports a change on Enter; only a new name
            // clears the message.
            InputEvent::Change => {
                let name = this.name_text(cx);
                if name != this.last_name {
                    this.last_name = name;
                    this.error = None;
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => this.create(cx),
            _ => {}
        });
        Self {
            name,
            location,
            format: Format::Butter,
            error: None,
            last_name: String::new(),
            busy: false,
            _subscription: subscription,
        }
    }

    /// Where new collections go when there is no better guess: next to the
    /// most recent one, or in the home folder.
    pub fn default_location(recent: Option<&Path>) -> PathBuf {
        recent
            .and_then(Path::parent)
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    fn name_text(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    /// The folder the collection will be made in.
    pub fn folder(&self, cx: &App) -> Option<PathBuf> {
        let name = self.name_text(cx);
        (!name.is_empty()).then(|| self.location.join(file_stem(&name)))
    }

    #[cfg(test)]
    pub fn set_format(&mut self, format: Format) {
        self.format = format;
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn create(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let name = self.name_text(cx);
        let Some(folder) = self.folder(cx) else {
            self.error = Some("Give the collection a name.".to_owned());
            cx.notify();
            return;
        };
        self.busy = true;
        self.error = None;
        cx.notify();
        let format = self.format;
        cx.spawn(async move |this, cx| {
            let target = folder.clone();
            let result = cx
                .background_spawn(async move { Collection::create(&target, &name, format) })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(NewCollectionEvent::Created(folder)),
                    Err(err) => this.error = Some(sentence(&err.to_string())),
                }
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
}

impl Focusable for NewCollection {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

impl Render for NewCollection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let label = |text: &'static str| {
            div()
                .text_size(px(12.0))
                .font_medium()
                .text_color(colors.text_secondary)
                .child(text)
        };
        let folder = self.folder(cx).unwrap_or_else(|| self.location.join("…"));
        let formats = crate::convert_dialog::FORMATS;
        let selected = formats.iter().position(|f| *f == self.format).unwrap_or(0);
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1p5()
                    .child(label("Name"))
                    .child(ui::input(&self.name)),
            )
            .child(
                v_flex().gap_1p5().child(label("Folder")).child(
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
                v_flex().gap_1p5().child(label("File format")).child(
                    RadioGroup::horizontal("format")
                        .selected_index(Some(selected))
                        .children(formats.iter().enumerate().map(|(i, f)| {
                            ui::radio(("format", i)).label(crate::convert_dialog::format_label(*f))
                        }))
                        .on_change(cx.listener(move |this, ix: &usize, _, cx| {
                            this.format = formats.get(*ix).copied().unwrap_or(Format::Butter);
                            cx.notify();
                        })),
                ),
            )
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_color(cx.theme().danger).child(error))
            })
    }
}

/// Opens the form in a dialog. `created` runs with the new collection's
/// folder after the dialog closes.
pub fn open_dialog(
    location: PathBuf,
    window: &mut Window,
    cx: &mut App,
    created: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(|cx| NewCollection::new(location, window, cx));
    let created = std::rc::Rc::new(created);
    window
        .subscribe(
            &form,
            cx,
            move |_, event: &NewCollectionEvent, window, cx| {
                let NewCollectionEvent::Created(folder) = event;
                window.close_dialog(cx);
                created(folder.clone(), window, cx);
            },
        )
        .detach();
    let focus = form.focus_handle(cx);
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let busy = form.read(cx).busy;
        let (create, enter) = (form.clone(), form.clone());
        dialog
            .title("New collection")
            .child(form.clone())
            // Making it closes the dialog, so a problem leaves it open.
            .on_ok(move |_, _, cx| {
                enter.update(cx, NewCollection::create);
                false
            })
            .footer(
                ui::dialog::footer(cx)
                    .child(
                        ui::button("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        ui::button("create")
                            .primary()
                            .label("Create collection")
                            .loading(busy)
                            .inactive(busy)
                            .on_click(move |_, _, cx| {
                                create.update(cx, NewCollection::create);
                            }),
                    ),
            )
    });
    window.focus(&focus, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    use gpui::{TestAppContext, VisualTestContext};

    struct Fixture {
        _dir: tempfile::TempDir,
        location: PathBuf,
        form: Entity<NewCollection>,
        created: std::rc::Rc<std::cell::RefCell<Vec<PathBuf>>>,
    }

    fn form(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let location = dir.path().to_path_buf();
        let created = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut form = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let f = cx.new(|cx| NewCollection::new(location.clone(), window, cx));
            let seen = created.clone();
            cx.subscribe(&f, move |_, _, NewCollectionEvent::Created(path), _| {
                seen.borrow_mut().push(path.clone());
            })
            .detach();
            form = Some(f.clone());
            gpui_component::Root::new(f, window, cx)
        });
        let form = form.unwrap();
        cx.update(|window, cx| {
            let focus = form.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        let fixture = Fixture {
            _dir: dir,
            location,
            form,
            created,
        };
        (fixture, cx)
    }

    #[gpui::test]
    fn typing_a_name_and_enter_makes_and_reports_the_collection(cx: &mut TestAppContext) {
        let (f, cx) = form(cx);
        cx.simulate_input("Shop API");
        let folder = cx.read_entity(&f.form, NewCollection::folder);
        assert_eq!(folder, Some(f.location.join("shop-api")));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(*f.created.borrow(), [f.location.join("shop-api")]);
        let c = Collection::open(f.location.join("shop-api")).unwrap();
        assert_eq!((c.name.as_str(), c.format), ("Shop API", Format::Butter));
    }

    #[gpui::test]
    fn the_bru_format_can_be_chosen(cx: &mut TestAppContext) {
        let (f, cx) = form(cx);
        cx.simulate_input("Legacy");
        cx.update(|_, cx| {
            f.form.update(cx, |form, cx| {
                form.set_format(Format::Bru);
                form.create(cx);
            });
        });
        cx.run_until_parked();
        let c = Collection::open(f.location.join("legacy")).unwrap();
        assert_eq!(c.format, Format::Bru);
    }

    #[gpui::test]
    fn problems_show_in_the_form_and_nothing_is_made(cx: &mut TestAppContext) {
        let (f, cx) = form(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let error = cx.read_entity(&f.form, |form, _| form.error().map(str::to_owned));
        assert_eq!(error.as_deref(), Some("Give the collection a name."));

        std::fs::create_dir(f.location.join("taken")).unwrap();
        std::fs::write(f.location.join("taken/notes.txt"), "x").unwrap();
        cx.simulate_input("Taken");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let error = cx.read_entity(&f.form, |form, _| form.error().map(str::to_owned));
        assert!(
            error
                .as_deref()
                .is_some_and(|e| e.ends_with("already has files in it.")),
            "{error:?}"
        );
        assert!(f.created.borrow().is_empty());
        // Typing again clears the message.
        cx.simulate_input("2");
        let error = cx.read_entity(&f.form, |form, _| form.error().map(str::to_owned));
        assert_eq!(error, None);
    }

    #[test]
    fn new_collections_go_next_to_the_last_one() {
        let dir = tempfile::tempdir().unwrap();
        let recent = dir.path().join("shop");
        assert_eq!(NewCollection::default_location(Some(&recent)), dir.path());
        // A recent collection whose folder is gone gives the home folder.
        let gone = Path::new("/nowhere/at/all/shop");
        assert_ne!(
            NewCollection::default_location(Some(gone)),
            Path::new("/nowhere/at/all")
        );
    }
}
