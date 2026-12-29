//! The Agents page of the Settings dialog: the switch that lets AI agents
//! use Butter, and connecting the agents on this computer.

use butter_core::agent::connect::{Change, Homes, Program, State};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Div, EventEmitter,
    FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::agents;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// What starts Butter for an agent that isn't listed.
const COMMAND: &str = "butter mcp";

pub enum AgentsPageEvent {
    /// Something couldn't be done, or worked after it couldn't.
    Error(Option<String>),
    /// Another part of the page is shown.
    Shown,
    /// The permissions of the open collection were asked for.
    Permissions,
}

pub struct AgentsPage {
    /// The name of the open collection.
    collection: Option<SharedString>,
    /// The agents, once looked for.
    programs: Vec<(Program, Result<State, String>)>,
    /// The agent about to be connected, and what that changes.
    connecting: Option<(Program, Change)>,
    busy: bool,
    /// The button that connects.
    connect: FocusHandle,
    /// The page's first control, for the focus to go back to.
    page: FocusHandle,
}

impl EventEmitter<AgentsPageEvent> for AgentsPage {}

impl AgentsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        agents::load(cx);
        let mut this = Self {
            collection: None,
            programs: Vec::new(),
            connecting: None,
            busy: false,
            connect: cx.focus_handle(),
            page: cx.focus_handle(),
        };
        if agents::enabled(cx) {
            this.look(cx);
        }
        this
    }

    pub fn set_collection(&mut self, name: SharedString) {
        self.collection = Some(name);
    }

    /// The agent about to be connected.
    pub fn connecting(&self) -> Option<Program> {
        self.connecting.as_ref().map(|(program, _)| *program)
    }

    /// Runs `work` on the agents' settings, off the UI thread, then `then`.
    fn work<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(&Homes) -> T + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(homes) = agents::homes() else {
            return;
        };
        self.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let done = cx.background_spawn(async move { work(&homes) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                then(this, done, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Finds the agents on this computer and whether they are connected.
    fn look(&mut self, cx: &mut Context<Self>) {
        self.work(
            |homes| Program::ALL.map(|program| (program, program.state(homes))),
            |this, programs, _| this.programs = programs.to_vec(),
            cx,
        );
    }

    pub fn enable(&mut self, on: bool, cx: &mut Context<Self>) {
        let error = agents::enable(on, cx).err().map(|err| sentence(&err));
        cx.emit(AgentsPageEvent::Error(error));
        if agents::enabled(cx) {
            self.look(cx);
        }
        cx.notify();
    }

    /// Shows what connecting `program` changes.
    pub fn show_connecting(
        &mut self,
        program: Program,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = window.window_handle();
        self.work(
            move |homes| program.preview(homes),
            move |this, change, cx| match change {
                Ok(change) => {
                    this.connecting = Some((program, change));
                    cx.emit(AgentsPageEvent::Error(None));
                    cx.emit(AgentsPageEvent::Shown);
                    let focus = this.connect.clone();
                    cx.defer(move |cx| {
                        handle
                            .update(cx, |_, window, cx| window.focus(&focus, cx))
                            .ok();
                    });
                }
                Err(why) => cx.emit(AgentsPageEvent::Error(Some(sentence(&why)))),
            },
            cx,
        );
    }

    /// Goes back to the list.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connecting = None;
        window.focus(&self.page, cx);
        cx.emit(AgentsPageEvent::Shown);
        cx.notify();
    }

    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(program) = self.connecting().filter(|_| !self.busy) else {
            return;
        };
        self.back(window, cx);
        self.set_connected(program, true, cx);
    }

    fn set_connected(&mut self, program: Program, connected: bool, cx: &mut Context<Self>) {
        self.work(
            move |homes| {
                if connected {
                    program.connect(homes)
                } else {
                    program.disconnect(homes)
                }
            },
            |this, done, cx| {
                cx.emit(AgentsPageEvent::Error(done.err().map(|err| sentence(&err))));
                this.look(cx);
            },
            cx,
        );
    }

    // ----- Drawing -----

    fn render_program(
        &self,
        program: Program,
        state: &Result<State, String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = theme::colors(cx);
        let name = program.name();
        let row = row(cx).child(div().flex_1().child(name));
        match state {
            Err(why) => row.child(
                div()
                    .max_w(px(420.0))
                    .text_size(px(12.5))
                    .text_color(cx.theme().danger)
                    .child(sentence(why)),
            ),
            Ok(State::NotInstalled) => {
                row.child(div().text_color(colors.text_secondary).child("Not found"))
            }
            Ok(State::Disconnected) => row.child(
                ui::button(SharedString::from(format!("connect-{name}")))
                    .debug_selector(move || format!("connect-{name}"))
                    .small()
                    .label("Connect…")
                    .accessibility_label(format!("Connect {name}"))
                    .inactive(self.busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_connecting(program, window, cx);
                    })),
            ),
            Ok(State::Connected) => row
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_color(colors.method_get)
                        .child(Icon::new(IconName::Check).size(px(14.0)))
                        .child("Connected"),
                )
                .child(
                    ui::button(SharedString::from(format!("disconnect-{name}")))
                        .debug_selector(move || format!("disconnect-{name}"))
                        .small()
                        .ghost()
                        .label("Disconnect")
                        .accessibility_label(format!("Disconnect {name}"))
                        .inactive(self.busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.set_connected(program, false, cx);
                        })),
                ),
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = agents::enabled(cx);
        let error = agents::error(cx).map(sentence);
        let secondary = theme::colors(cx).text_secondary;
        let mut rows: Vec<Div> = self
            .programs
            .iter()
            .map(|(program, state)| self.render_program(*program, state, cx))
            .collect();
        rows.push(
            row(cx)
                .child(div().flex_1().child("Another agent"))
                .child(mono(COMMAND).text_color(secondary))
                .child(copy_button("copy-mcp", COMMAND)),
        );
        let collection = self.collection.clone();
        v_flex()
            .gap_5()
            .track_focus(&self.page)
            .child(
                h_flex()
                    .child(div().flex_1().font_semibold().child("AI agents"))
                    .child(
                        ui::switch("ai-agents")
                            .checked(on)
                            .accessibility_label("AI agents")
                            .inactive(error.is_some())
                            .on_click(cx.listener(|this, on: &bool, _, cx| this.enable(*on, cx))),
                    ),
            )
            .children(error.map(|error| div().text_color(cx.theme().danger).child(error)))
            .when(on, |d| {
                d.child(
                    frame(cx).children(
                        rows.into_iter()
                            .enumerate()
                            .map(|(ix, row)| row.when(ix > 0, gpui::Styled::border_t_1)),
                    ),
                )
                .children(collection.map(|name| {
                    h_flex().child(
                        ui::button("agent-permissions")
                            .debug_selector(|| "agent-permissions".to_owned())
                            .label(format!("Permissions for {name}…"))
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(AgentsPageEvent::Permissions);
                            })),
                    )
                }))
            })
            .into_any_element()
    }

    fn render_connecting(
        &self,
        program: Program,
        change: &Change,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let secondary = theme::colors(cx).text_secondary;
        let green = theme::colors(cx).method_get;
        let caption = || div().text_size(px(12.5)).text_color(secondary);
        let lines = change.lines.iter().map(|line| {
            h_flex()
                .px_3()
                .when(line.added, |d| d.bg(green.opacity(0.13)))
                .when(!line.added, |d| d.text_color(secondary))
                .child(
                    div()
                        .w(px(18.0))
                        .flex_none()
                        .text_color(green)
                        .child(if line.added { "+" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        // Spaces at the start of a line are kept.
                        .child(line.text.replace(' ', "\u{a0}")),
                )
        });
        v_flex()
            .gap_5()
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        caption()
                            .font_family("JetBrains Mono")
                            .child(crate::paths::display_path(&change.file)),
                    )
                    .child(
                        frame(cx)
                            .py_2()
                            .bg(theme.background)
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .line_height(px(20.0))
                            .children(lines),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(caption().child("Or run this yourself"))
                    .child(
                        frame(cx).child(
                            row(cx)
                                .child(mono(program.command()).flex_1().min_w_0().truncate())
                                .child(copy_button("copy-command", program.command())),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(ui::button("connect-cancel").label("Cancel").on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.back(window, cx)),
                    ))
                    .child(
                        ui::button("connect")
                            .debug_selector(|| "connect".to_owned())
                            .primary()
                            .label("Connect")
                            .track_focus(&self.connect)
                            .inactive(self.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.connect(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

fn copy_button(id: &'static str, text: &'static str) -> ui::Button {
    ui::button(id)
        .small()
        .ghost()
        .icon(IconName::Copy)
        .tooltip("Copy command")
        .on_click(move |_: &ClickEvent, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        })
}

fn mono(text: &'static str) -> Div {
    div()
        .font_family("JetBrains Mono")
        .text_size(px(12.5))
        .child(text)
}

fn frame(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
}

fn row(cx: &App) -> Div {
    h_flex()
        .min_h(px(46.0))
        .px_3()
        .py_1p5()
        .gap_3()
        .border_color(cx.theme().border)
}

impl Render for AgentsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.connecting {
            Some((program, change)) => self.render_connecting(*program, change, cx),
            None => self.render_list(cx),
        }
    }
}
