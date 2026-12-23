//! The Python tab of a collection's settings: whether its Python scripts
//! run on this machine, and which Python runs them. The Settings dialog
//! shows the same choice of Python, for all collections.
//!
//! Both are this machine's only: the answer lives in Butter's state folder,
//! where a collection can't give it for itself, the collection's Python in
//! its `.butter/local.json`, and the one for all collections in
//! `python.json` in Butter's settings folder. A choice is saved at once; a
//! field when it is left or Enter is pressed.

use std::path::PathBuf;

use butter_core::python::{self, Choice};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::radio::RadioGroup;
use gpui_component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};

use crate::session::{Session, default_python};
use crate::sidebar::sentence;
use crate::theme;
use crate::ui;

pub enum PythonViewEvent {
    Notice(String),
}

/// The choices, in the order they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// The one chosen for all collections.
    Default,
    Butter,
    Project,
    System,
    Pyenv,
    Conda,
    Path,
}

impl Pick {
    const ALL: [Pick; 7] = [
        Pick::Default,
        Pick::Butter,
        Pick::Project,
        Pick::System,
        Pick::Pyenv,
        Pick::Conda,
        Pick::Path,
    ];

    fn of(choice: Option<&Choice>) -> Self {
        match choice {
            None => Pick::Default,
            Some(Choice::Butter) => Pick::Butter,
            Some(Choice::Project) => Pick::Project,
            Some(Choice::System) => Pick::System,
            Some(Choice::Pyenv { .. }) => Pick::Pyenv,
            Some(Choice::Conda { .. }) => Pick::Conda,
            Some(Choice::Path { .. }) => Pick::Path,
        }
    }
}

/// The Python a setup gives, as found: its path and version, or why there
/// is none.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    Looking,
    /// Butter's environment, which is made when a script first needs it.
    NotMade(PathBuf),
    Python {
        path: PathBuf,
        version: String,
    },
    Missing(String),
    /// Each collection's own, as for the project's `.venv` for all.
    Nothing,
}

/// The choice the fields were last filled from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Shown {
    Nothing,
    /// `None` for "as for all collections".
    Choice(Option<Choice>),
}

pub struct PythonView {
    /// The collection's session; `None` for the choice for all collections.
    session: Option<Entity<Session>>,
    /// The choice shown, which may not be saved yet: pyenv, conda and a
    /// path are saved once their field makes one.
    pick: Pick,
    version: Entity<InputState>,
    conda: Entity<InputState>,
    path: Entity<InputState>,
    /// Why the field's value can't be used.
    field_error: Option<String>,
    /// The choice last shown, to fill the fields again only on a change.
    shown: Shown,
    found: Found,
    /// Looking for the Python, while it goes.
    finding: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PythonViewEvent> for PythonView {}

impl PythonView {
    /// The Python tab of `session`'s collection.
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::make(Some(session), window, cx)
    }

    /// The choice for all collections.
    pub fn for_all(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::make(None, window, cx)
    }

    fn make(session: Option<Entity<Session>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let version = input("As .python-version says", window, cx);
        let conda = input("base", window, cx);
        let path = input("/usr/bin/python3", window, cx);
        let mut subscriptions = Vec::new();
        if let Some(session) = &session {
            subscriptions.push(cx.observe_in(session, window, |this, _, window, cx| {
                this.refresh(window, cx);
            }));
        }
        for state in [&version, &conda, &path] {
            subscriptions.push(cx.subscribe_in(
                state,
                window,
                |this, _, event, _, cx| match event {
                    InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(cx),
                    InputEvent::Change if this.field_error.is_some() => {
                        this.field_error = None;
                        cx.notify();
                    }
                    _ => {}
                },
            ));
        }
        let mut this = Self {
            session,
            pick: Pick::Default,
            version,
            conda,
            path,
            field_error: None,
            shown: Shown::Nothing,
            found: Found::Looking,
            finding: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.refresh(window, cx);
        this
    }

    /// Fills the fields from the settings when they changed elsewhere.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = match &self.session {
            Some(session) => session.read(cx).python_choice(),
            None => Some(default_python()),
        };
        if self.shown == Shown::Choice(choice.clone()) {
            return;
        }
        self.pick = Pick::of(choice.as_ref());
        let (version, env, path) = match &choice {
            Some(Choice::Pyenv { version }) => (
                version.clone().unwrap_or_default(),
                String::new(),
                String::new(),
            ),
            Some(Choice::Conda { env }) => (String::new(), env.clone(), String::new()),
            Some(Choice::Path { path }) => {
                (String::new(), String::new(), path.display().to_string())
            }
            _ => Default::default(),
        };
        for (state, value) in [
            (&self.version, version),
            (&self.conda, env),
            (&self.path, path),
        ] {
            if !value.is_empty() && state.read(cx).value() != value.as_str() {
                state.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        self.shown = Shown::Choice(choice);
        self.find(cx);
        cx.notify();
    }

    /// The setup the saved settings give, and the folder it is for; `None`
    /// when it depends on the collection, as the project's `.venv` for all.
    fn setup(&self, cx: &App) -> Option<(python::Setup, PathBuf)> {
        if let Some(session) = &self.session {
            let session = session.read(cx);
            return Some((session.python_setup(), session.collection().root.clone()));
        }
        let choice = default_python();
        if choice == Choice::Project {
            return None;
        }
        let venv = python::butter_venv(&crate::paths::data_dir()?);
        let home = std::env::var_os("HOME").map_or_default(PathBuf::from);
        Some((python::Setup { choice, venv }, home))
    }

    /// Looks for the Python the saved settings give, off the UI thread.
    fn find(&mut self, cx: &mut Context<Self>) {
        let Some((setup, root)) = self.setup(cx) else {
            self.found = Found::Nothing;
            return;
        };
        self.found = Found::Looking;
        self.finding = cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    if setup.choice == Choice::Butter && !python::venv_python(&setup.venv).is_file()
                    {
                        return Found::NotMade(setup.venv);
                    }
                    match python::interpreter(&setup, &root, &|| false) {
                        Ok(path) => match python::version(&path) {
                            Ok(version) => Found::Python { path, version },
                            Err(why) => Found::Missing(why),
                        },
                        Err(why) => Found::Missing(why),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.found = found;
                cx.notify();
            })
            .ok();
        });
    }

    /// The choice the fields make for `pick`; `Err` when a field is needed
    /// and empty.
    fn choice(&self, pick: Pick, cx: &App) -> Result<Option<Choice>, String> {
        let value = |state: &Entity<InputState>| state.read(cx).value().trim().to_owned();
        Ok(match pick {
            Pick::Default => None,
            Pick::Butter => Some(Choice::Butter),
            Pick::Project => Some(Choice::Project),
            Pick::System => Some(Choice::System),
            Pick::Pyenv => Some(Choice::Pyenv {
                version: Some(value(&self.version)).filter(|v| !v.is_empty()),
            }),
            Pick::Conda => {
                let env = value(&self.conda);
                if env.is_empty() {
                    return Err("Name the conda environment.".into());
                }
                Some(Choice::Conda { env })
            }
            Pick::Path => {
                let path = value(&self.path);
                if path.is_empty() {
                    return Err("Give the path of a Python.".into());
                }
                Some(Choice::Path { path: path.into() })
            }
        })
    }

    pub fn set_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        self.pick = pick;
        self.field_error = None;
        cx.notify();
        // Conda and a path wait for their field.
        if let Ok(choice) = self.choice(pick, cx) {
            self.save(choice, cx);
        }
    }

    /// Keeps what was typed, once the field is left.
    fn commit(&mut self, cx: &mut Context<Self>) {
        match self.choice(self.pick, cx) {
            Ok(choice) => {
                if self.field_error.take().is_some() {
                    cx.notify();
                }
                if self.shown != Shown::Choice(choice.clone()) {
                    self.save(choice, cx);
                }
            }
            Err(why) => {
                self.field_error = Some(why);
                cx.notify();
            }
        }
    }

    fn save(&mut self, choice: Option<Choice>, cx: &mut Context<Self>) {
        let result = match &self.session {
            Some(session) => {
                session.update(cx, |session, cx| session.set_python_choice(choice, cx))
            }
            None => save_default(choice.unwrap_or_default()),
        };
        if self.session.is_none() {
            self.shown = Shown::Nothing;
            self.find(cx);
        }
        if let Err(err) = result {
            cx.emit(PythonViewEvent::Notice(err));
        }
    }

    pub fn set_answer(&mut self, answer: Option<bool>, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let result = session.update(cx, |session, cx| session.set_python_answer(answer, cx));
        if let Err(err) = result {
            cx.emit(PythonViewEvent::Notice(err));
        }
    }

    /// The choices listed: all of them for a collection; for all
    /// collections, all but "as for all collections".
    fn picks(&self) -> &'static [Pick] {
        if self.session.is_some() {
            &Pick::ALL
        } else {
            &Pick::ALL[1..]
        }
    }

    #[cfg(test)]
    pub fn type_into(
        &mut self,
        field: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = match field {
            "version" => &self.version,
            "conda" => &self.conda,
            _ => &self.path,
        };
        state.update(cx, |input, cx| input.set_value(text, window, cx));
        self.commit(cx);
    }

    #[cfg(test)]
    pub fn field_error(&self) -> Option<&str> {
        self.field_error.as_deref()
    }

    fn render_field(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, state) = match self.pick {
            Pick::Pyenv => ("Version", &self.version),
            Pick::Conda => ("Environment", &self.conda),
            Pick::Path => ("Path", &self.path),
            _ => return None,
        };
        let secondary = theme::colors(cx).text_secondary;
        let _danger = cx.theme().danger;
        Some(
            v_flex()
                .gap_2()
                .pl(px(26.0))
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            div()
                                .w(px(96.0))
                                .flex_none()
                                .text_color(secondary)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .max_w(px(420.0))
                                .child(ui::input(state).mono().error(self.field_error.is_some())),
                        ),
                )
                .when_some(self.field_error.clone(), |d, error| {
                    d.child(ui::field_error(error, cx).pl(px(108.0)).mt(px(-3.0)))
                })
                .into_any_element(),
        )
    }

    /// The Python found, in a line.
    fn render_found(&self, cx: &App) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let (text, color, mono) = match &self.found {
            Found::Looking => ("Looking…".to_owned(), secondary, false),
            Found::NotMade(venv) => (
                format!("Not made yet · {}", crate::paths::display_path(venv)),
                secondary,
                true,
            ),
            Found::Python { path, version } => (
                format!("Python {version} · {}", crate::paths::display_path(path)),
                secondary,
                true,
            ),
            Found::Missing(why) => (sentence(why), cx.theme().danger, false),
            Found::Nothing => (String::new(), secondary, false),
        };
        div()
            .text_size(px(12.0))
            .text_color(color)
            .when(mono, |d| d.font_family("JetBrains Mono"))
            .child(text)
    }
}

/// A label above a group of choices.
fn heading(text: &'static str, cx: &App) -> impl IntoElement {
    h_flex()
        .h(px(24.0))
        .text_size(px(11.5))
        .font_semibold()
        .text_color(theme::colors(cx).text_secondary)
        .child(text)
}

/// Saves the Python for all collections, and forgets the Pythons found
/// with the old one.
fn save_default(choice: Choice) -> Result<(), String> {
    let file = crate::paths::python_defaults_file()
        .ok_or_else(|| "Couldn't save the setting: Butter has no settings folder".to_owned())?;
    let mut defaults = python::Defaults::load(&file).unwrap_or_default();
    defaults.interpreter = choice;
    let result = defaults
        .save(&file)
        .map_err(|err| format!("Couldn't save the setting: {err}"));
    python::forget_found();
    butter_core::script::stop_idle_workers();
    crate::language_server::stop_all();
    result
}

impl PythonView {
    fn render_choices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let picks = self.picks();
        let picked = picks.iter().position(|p| *p == self.pick);
        let label = |pick: Pick| -> SharedString {
            match pick {
                Pick::Default => {
                    format!("As for all collections ({})", default_python().label()).into()
                }
                Pick::Butter => "Butter's environment".into(),
                Pick::Project => "The project's .venv".into(),
                Pick::System => "The system's Python".into(),
                Pick::Pyenv => "pyenv".into(),
                Pick::Conda => "conda".into(),
                Pick::Path => "Another Python".into(),
            }
        };
        let id = |pick: Pick| match pick {
            Pick::Default => "default",
            Pick::Butter => "butter",
            Pick::Project => "project",
            Pick::System => "system",
            Pick::Pyenv => "pyenv",
            Pick::Conda => "conda",
            Pick::Path => "path",
        };
        v_flex()
            .gap_3()
            .child(
                RadioGroup::vertical("python-choice")
                    .selected_index(picked)
                    .children(
                        picks
                            .iter()
                            .map(|&pick| ui::radio(id(pick)).label(label(pick))),
                    )
                    .on_change(cx.listener(move |this, ix: &usize, _, cx| {
                        let pick = this.picks()[*ix];
                        this.set_pick(pick, cx);
                    })),
            )
            .children(self.render_field(cx))
            .when(self.found != Found::Nothing, |d| {
                d.child(self.render_found(cx))
            })
    }
}

impl Render for PythonView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(session) = &self.session else {
            return self.render_choices(cx).into_any_element();
        };
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let secondary = colors.text_secondary;
        let session = session.read(cx);
        let error = session.local_error().map(str::to_owned);
        let answer = match session.python_answer() {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        };
        v_flex()
            .px_3()
            .pb_3()
            .gap_5()
            .child(
                h_flex().child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(theme.radius)
                        .bg(colors.raised)
                        .text_size(px(11.5))
                        .text_color(secondary)
                        .child("On this computer only"),
                ),
            )
            .children(error.map(|error| {
                div()
                    .px_3()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(theme.danger.opacity(0.12))
                    .child(error)
            }))
            .child(
                v_flex().gap_1().child(heading("Python scripts", cx)).child(
                    RadioGroup::vertical("python-answer")
                        .selected_index(Some(answer))
                        .child(ui::radio("ask").label("Ask before they run"))
                        .child(ui::radio("run").label("Run them"))
                        .child(ui::radio("refuse").label("Don't run them"))
                        .on_change(cx.listener(|this, ix: &usize, _, cx| {
                            let answer = match ix {
                                0 => None,
                                1 => Some(true),
                                _ => Some(false),
                            };
                            this.set_answer(answer, cx);
                        })),
                ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(heading("Python", cx))
                    .child(self.render_choices(cx)),
            )
            .into_any_element()
    }
}
