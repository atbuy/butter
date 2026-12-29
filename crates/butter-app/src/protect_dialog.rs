//! The dialogs about an environment's password: protecting it, unlocking
//! it, changing the password and removing the protection.
//!
//! Making a key from a password is slow on purpose, so it runs off the UI
//! thread, and the dialog stays open until it is known to be right.

use std::cell::RefCell;
use std::rc::Rc;

use butter_core::protect::Protection;
use butter_core::secrets::SecretError;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::session::{Session, UNLOCKED_FOR};
use crate::sidebar::sentence;
use crate::theme;
use crate::toast::{self, Toast};
use crate::ui::{self, Inactive as _};

/// What the passwords typed are for, off the UI thread.
type Work = Box<dyn FnOnce(&Protection, &[String]) -> Result<(), SecretError> + Send>;
/// Makes the work as the dialog is answered.
type Prepare = Box<dyn Fn(&mut App) -> Work>;

/// The passwords were right, and it is done.
struct Done;

/// Marks a variable as secret.
type Mark = Rc<dyn Fn(&str, &mut Window, &mut App)>;

struct PasswordForm {
    session: Entity<Session>,
    fields: Vec<(&'static str, Entity<InputState>)>,
    /// Whether the last field repeats the one before.
    repeated: bool,
    /// Plain variables that look like secrets, and what marks them.
    suspects: Vec<SharedString>,
    mark: Option<Mark>,
    /// Shown under the fields.
    note: Option<&'static str>,
    prepare: Prepare,
    /// The field that is wrong, and why.
    error: Option<(usize, SharedString)>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Done> for PasswordForm {}

impl PasswordForm {
    fn new(
        session: Entity<Session>,
        labels: &[&'static str],
        repeated: bool,
        prepare: Prepare,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields: Vec<_> = labels
            .iter()
            .map(|label| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        // Its name for screen readers.
                        .placeholder(*label)
                });
                (*label, input)
            })
            .collect();
        let subscriptions = fields
            .iter()
            .map(|(_, input)| {
                let mut last = input.read(cx).value();
                cx.subscribe(input, move |this, input, event, cx| {
                    // Enter reports a change too: only another text clears
                    // the message.
                    let text = input.read(cx).value();
                    if matches!(event, InputEvent::Change) && text != last {
                        last = text;
                        if this.error.take().is_some() {
                            cx.notify();
                        }
                    }
                })
            })
            .collect();
        Self {
            session,
            fields,
            repeated,
            suspects: Vec::new(),
            mark: None,
            note: None,
            prepare,
            error: None,
            busy: false,
            _subscriptions: subscriptions,
        }
    }

    fn fail(&mut self, field: usize, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some((field, message.into()));
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let typed: Vec<String> = self
            .fields
            .iter()
            .map(|(_, input)| input.read(cx).value().to_string())
            .collect();
        let last = typed.len() - 1;
        let asked = if self.repeated { last } else { typed.len() };
        if let Some(empty) = typed.iter().take(asked).position(String::is_empty) {
            return self.fail(empty, "Enter a password", cx);
        }
        if self.repeated && typed[last] != typed[last - 1] {
            return self.fail(last, "The passwords don't match", cx);
        }
        let work = (self.prepare)(cx);
        let session = self.session.clone();
        let protection = session.read(cx).protection().clone();
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { work(&protection, &typed) })
                .await;
            // Also when the dialog was closed meanwhile.
            session.update(cx, Session::protection_changed);
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(Done),
                    // It is protected all the same.
                    Err(err @ SecretError::LeftBehind { .. }) => {
                        toast::show(Toast::error_message(sentence(&err.to_string())), cx);
                        cx.emit(Done);
                    }
                    Err(SecretError::WrongPassword) => this.fail(0, "Wrong password", cx),
                    Err(err) => this.fail(last, sentence(&err.to_string()), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_suspect(&self, name: &SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let warning = cx.theme().warning;
        let marked = name.clone();
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(cx.theme().radius)
            .bg(warning.opacity(0.12))
            .child(
                Icon::empty()
                    .path("icons/triangle-alert.svg")
                    .size(px(14.0))
                    .flex_none()
                    .text_color(warning),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(name.clone()),
                    )
                    .child(div().flex_none().child("looks like a secret")),
            )
            .child(
                ui::button(SharedString::from(format!("mark-{name}")))
                    .debug_selector(|| "mark-secret".to_owned())
                    .small()
                    .label("Mark as secret")
                    .inactive(self.busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if let Some(mark) = this.mark.clone() {
                            mark(&marked, window, cx);
                        }
                        this.suspects.retain(|s| *s != marked);
                        // The button goes, and would take the focus along.
                        let empty =
                            |(_, f): &&(_, Entity<InputState>)| f.read(cx).value().is_empty();
                        let next = this.fields.iter().find(empty).or(this.fields.last());
                        if let Some((_, field)) = next.cloned() {
                            field.update(cx, |field, cx| field.focus(window, cx));
                        }
                        cx.notify();
                    })),
            )
    }
}

impl Render for PasswordForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let suspects: Vec<_> = self
            .suspects
            .iter()
            .map(|name| self.render_suspect(name, cx).into_any_element())
            .collect();
        v_flex()
            .gap_4()
            .children(self.fields.iter().enumerate().map(|(ix, (label, input))| {
                let error = self
                    .error
                    .as_ref()
                    .filter(|(field, _)| *field == ix)
                    .map(|(_, message)| message.clone());
                v_flex()
                    .gap_1p5()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_medium()
                            .text_color(secondary)
                            .child(*label),
                    )
                    .child(ui::input(input).mask_toggle().error(error.is_some()))
                    .children(error.map(|error| ui::field_error(error, cx)))
            }))
            .children(suspects)
            .when_some(self.note, |d, note| {
                d.child(div().text_color(secondary).child(note))
            })
    }
}

/// Opens `form` in a dialog. `done` runs once it is answered and closed.
fn open(
    form: &Entity<PasswordForm>,
    title: String,
    action: &'static str,
    danger: bool,
    window: &mut Window,
    cx: &mut App,
    done: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let done = RefCell::new(Some(done));
    window
        .subscribe(form, cx, move |_, Done, window, cx| {
            window.close_dialog(cx);
            if let Some(done) = done.take() {
                done(window, cx);
            }
        })
        .detach();
    let first = form.read(cx).fields[0].1.clone();
    let ok = cx.focus_handle();
    let form = form.clone();
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let busy = form.read(cx).busy;
        let answer = form.clone();
        let button = ui::dialog::ok(action, &ok)
            .loading(busy)
            .inactive(busy)
            .when(danger, gpui_component::button::ButtonVariants::danger);
        dialog
            .title(title.clone())
            .w(ui::dialog::CONFIRM)
            .child(form.clone())
            .footer(ui::dialog::buttons(button, cx))
            // It closes once the password is known to be right.
            .on_ok(move |_, _, cx| {
                answer.update(cx, PasswordForm::submit);
                false
            })
    });
    first.update(cx, |input, cx| input.focus(window, cx));
}

/// Asks for the password of `environment`, and calls `then` once it is
/// unlocked and the dialog has closed.
pub fn unlock(
    session: &Entity<Session>,
    environment: String,
    window: &mut Window,
    cx: &mut App,
    then: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let title = format!("Unlock {environment}");
    let prepare: Prepare = Box::new(move |_| {
        let environment = environment.clone();
        Box::new(move |protection, typed| protection.unlock(&environment, &typed[0], UNLOCKED_FOR))
    });
    let form =
        cx.new(|cx| PasswordForm::new(session.clone(), &["Password"], false, prepare, window, cx));
    open(&form, title, "Unlock", false, window, cx, then);
}

type Then = Box<dyn FnOnce(&mut Window, &mut App)>;

/// What protecting an environment needs from its editor.
pub struct Protect {
    pub environment: String,
    /// Plain variables that look like secrets.
    pub suspects: Vec<String>,
    /// Marks one of them as secret.
    pub mark: Mark,
    /// Gives what saves the environment as edited and returns the names of
    /// its secrets, off the UI thread.
    pub save: Box<dyn Fn(&mut App) -> SaveNames>,
    /// Runs once it is protected.
    pub done: Then,
}

pub type SaveNames = Box<dyn FnOnce() -> Result<Vec<String>, SecretError> + Send>;

/// Asks for a password to protect an environment with.
pub fn protect(session: &Entity<Session>, what: Protect, window: &mut Window, cx: &mut App) {
    let Protect {
        environment,
        suspects,
        mark,
        save,
        done,
    } = what;
    let title = format!("Protect {environment}");
    let protected = format!("{environment} is protected");
    let places = session.clone();
    let prepare: Prepare = Box::new(move |cx| {
        let environment = environment.clone();
        let save = save(cx);
        let places = places.read(cx).open_places();
        Box::new(move |protection, typed| {
            let names = save()?;
            protection.protect(&environment, &typed[0], &names, &places())
        })
    });
    let form = cx.new(|cx| {
        let labels = ["Password", "Repeat password"];
        let mut form = PasswordForm::new(session.clone(), &labels, true, prepare, window, cx);
        form.suspects = suspects.into_iter().map(Into::into).collect();
        form.mark = Some(mark);
        form.note = Some("If you forget the password, you'll need to enter these secrets again.");
        form
    });
    open(
        &form,
        title,
        "Protect",
        false,
        window,
        cx,
        move |window, cx| {
            done(window, cx);
            toast::show(Toast::success(protected), cx);
        },
    );
}

/// Asks for the password of `environment` and a new one.
pub fn change_password(
    session: &Entity<Session>,
    environment: String,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Change password for {environment}");
    let prepare: Prepare = Box::new(move |_| {
        let environment = environment.clone();
        Box::new(move |protection, typed| {
            protection.change_password(&environment, &typed[0], &typed[1])
        })
    });
    let form = cx.new(|cx| {
        let labels = ["Current password", "New password", "Repeat new password"];
        PasswordForm::new(session.clone(), &labels, true, prepare, window, cx)
    });
    open(
        &form,
        title,
        "Change password",
        false,
        window,
        cx,
        |_, cx| toast::show(Toast::success("Password changed"), cx),
    );
}

/// Asks for the password of `environment` to stop protecting it.
pub fn unprotect(
    session: &Entity<Session>,
    environment: String,
    window: &mut Window,
    cx: &mut App,
) {
    let title = format!("Remove protection from {environment}?");
    let places = session.clone();
    let prepare: Prepare = Box::new(move |cx| {
        let environment = environment.clone();
        let places = places.read(cx).open_places();
        Box::new(move |protection, typed| {
            let store = places().swap_remove(0);
            protection.unprotect(&environment, &typed[0], &*store)
        })
    });
    let form =
        cx.new(|cx| PasswordForm::new(session.clone(), &["Password"], false, prepare, window, cx));
    open(
        &form,
        title,
        "Remove protection",
        true,
        window,
        cx,
        |_, cx| toast::show(Toast::success("Protection removed"), cx),
    );
}
