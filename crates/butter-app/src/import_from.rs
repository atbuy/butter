//! The first step of an import: files, or the address an API describes
//! itself at.

use std::path::PathBuf;

use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    Styled as _, Subscription, Task, Window, div,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{WindowExt as _, h_flex, v_flex};

use crate::engine::{self, Job};
use crate::import_dialog::{self, Loaded};
use crate::sidebar::sentence;
use crate::ui::{self, Inactive as _};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Address,
}

#[derive(Clone)]
pub enum ImportFromEvent {
    /// These files were chosen.
    Files(Vec<PathBuf>),
    /// This was at the address.
    Loaded(Box<Loaded>),
}

pub struct ImportFrom {
    kind: Kind,
    address: Entity<InputState>,
    /// What the open collection sends with: its certificates and proxy.
    job: Option<Job>,
    error: Option<String>,
    /// The text in the field as last seen, to tell a change from Enter.
    last: String,
    fetching: Option<Task<()>>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ImportFromEvent> for ImportFrom {}

impl ImportFrom {
    fn new(job: Option<Job>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = cx.new(|cx| {
            InputState::new(window, cx).placeholder("http://localhost:8000/openapi.json")
        });
        let subscription = cx.subscribe(&address, |this, input, event, cx| match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                if text != this.last {
                    this.last = text;
                    this.error = None;
                    // What is on its way is for the address before.
                    this.fetching = None;
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => this.next(cx),
            _ => {}
        });
        Self {
            kind: Kind::File,
            address,
            job,
            error: None,
            last: String::new(),
            fetching: None,
            focus: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    fn pick(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.error = None;
        if kind == Kind::Address {
            self.address.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    /// Asks for the files, or gets what is at the address.
    fn next(&mut self, cx: &mut Context<Self>) {
        match self.kind {
            Kind::File => Self::choose_files(cx),
            Kind::Address => self.fetch(cx),
        }
    }

    fn choose_files(cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && !paths.is_empty()
            {
                this.update(cx, |_, cx| cx.emit(ImportFromEvent::Files(paths)))
                    .ok();
            }
        })
        .detach();
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let mut url = self.address.read(cx).value().trim().to_owned();
        if url.is_empty() || self.fetching.is_some() {
            return;
        }
        if !url.contains("://") {
            url.insert_str(0, "http://");
        }
        self.error = None;
        let fetching = engine::fetch_description(&url, self.job.clone());
        self.fetching = Some(cx.spawn(async move |this, cx| {
            let text = fetching
                .await
                .unwrap_or_else(|err| Err(format!("fetching stopped: {err}")));
            let loaded = match text {
                Ok(text) => {
                    cx.background_spawn(async move { import_dialog::load_fetched(&url, text) })
                        .await
                }
                Err(why) => Err(sentence(&why)),
            };
            this.update(cx, |this, cx| {
                this.fetching = None;
                match loaded {
                    Ok(loaded) => cx.emit(ImportFromEvent::Loaded(Box::new(loaded))),
                    Err(why) => this.error = Some(why),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    #[cfg(test)]
    pub fn type_address(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.pick(Kind::Address, window, cx);
        self.address
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
    }

    #[cfg(test)]
    pub fn fetch_now(&mut self, cx: &mut Context<Self>) {
        self.fetch(cx);
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl Focusable for ImportFrom {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ImportFrom {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let kinds = ui::segments("import-from", "Import from", self.kind)
            .choice(Kind::File, "File")
            .choice(Kind::Address, "Address")
            .on_pick(move |kind, window, cx| {
                this.update(cx, |this, cx| this.pick(kind, window, cx)).ok();
            });
        let field = match self.kind {
            Kind::File => ui::button("choose-files")
                .debug_selector(|| "choose-files".to_owned())
                .primary()
                .label("Choose file…")
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| Self::choose_files(cx)))
                .into_any_element(),
            Kind::Address => div()
                .flex_1()
                .min_w_0()
                .child(ui::input(&self.address).mono().error(self.error.is_some()))
                .into_any_element(),
        };
        v_flex()
            .track_focus(&self.focus)
            .gap_2()
            .child(h_flex().gap_2().child(kinds).child(field))
            .when_some(self.error.clone(), |d, error| {
                d.child(ui::field_error(error, cx))
            })
    }
}

/// Opens the dialog. `done` gets what was chosen once it is closed.
pub fn open_dialog(
    job: Option<Job>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(&ImportFromEvent, &mut Window, &mut App) + 'static,
) -> Entity<ImportFrom> {
    let form = cx.new(|cx| ImportFrom::new(job, window, cx));
    let done = std::rc::Rc::new(done);
    window
        .subscribe(&form, cx, move |_, event: &ImportFromEvent, window, cx| {
            window.close_dialog(cx);
            // What comes next may open a dialog, which this one mustn't
            // take with it as it closes.
            let (done, event) = (std::rc::Rc::clone(&done), event.clone());
            window.defer(cx, move |window, cx| done(&event, window, cx));
        })
        .detach();
    let focus = form.focus_handle(cx);
    let shown = form.clone();
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let (next, enter) = (shown.clone(), shown.clone());
        let (address, busy, empty) = {
            let form = shown.read(cx);
            (
                form.kind == Kind::Address,
                form.fetching.is_some(),
                form.address.read(cx).value().trim().is_empty(),
            )
        };
        dialog
            .title("Import")
            .child(shown.clone())
            .on_ok(move |_, _, cx| {
                enter.update(cx, ImportFrom::next);
                false
            })
            .footer(
                ui::dialog::footer(cx)
                    .child(
                        ui::button("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .when(address, |footer| {
                        footer.child(
                            ui::button("next")
                                .debug_selector(|| "import-next".to_owned())
                                .primary()
                                .label("Next")
                                .loading(busy)
                                .inactive(busy || empty)
                                .on_click(move |_, _, cx| next.update(cx, ImportFrom::next)),
                        )
                    }),
            )
    });
    window.focus(&focus, cx);
    form
}
