//! The Settings dialog: the theme, how requests open, Vim keys, the Python
//! that runs scripts, AI agents, the keyboard shortcuts and Butter's version. Every change applies and is
//! saved at once.
//!
//! The dialog shows the settings; the workspace owns them, so changes to
//! `settings.json` go out as [`SettingsDialogEvent::Changed`]. Shortcuts are
//! changed here, in [`UserKeys`].

use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, KeystrokeEvent, ParentElement as _,
    Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Toggled, Window, div, point, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::kbd::Kbd;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::about_page::{AboutPage, AboutPageEvent};
use crate::actions::{
    self, CloseDialog, Quit, ResetZoom, SelectFirst, SelectLast, SelectNext, SelectPrevious,
    ZoomIn, ZoomOut,
};
use crate::agents_page::{AgentsPage, AgentsPageEvent};
use crate::keymap::{self, COMMANDS, Command, Group, UserKeys};
use crate::python_view::{PythonView, PythonViewEvent};
use crate::settings::{Appearance, Motion, Settings, TabMode};
use crate::theme::{self, Preview};
use crate::ui::{self, Inactive as _};

const WIDTH: f32 = 900.0;
const MAX_HEIGHT: f32 = 640.0;
const NAV_WIDTH: f32 = 200.0;
const HEADER_HEIGHT: f32 = 52.0;
const CARD_WIDTH: f32 = 150.0;
const SAMPLE_HEIGHT: f32 = 84.0;

/// A page of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Editor,
    Scripts,
    Agents,
    Shortcuts,
    About,
}

impl Section {
    pub(crate) const ALL: [Section; 6] = [
        Section::Appearance,
        Section::Editor,
        Section::Scripts,
        Section::Agents,
        Section::Shortcuts,
        Section::About,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Editor => "Editor",
            Section::Scripts => "Scripts",
            Section::Agents => "Agents",
            Section::Shortcuts => "Keyboard shortcuts",
            Section::About => "About",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Section::Appearance => "icons/palette.svg",
            Section::Editor => "icons/panel-top.svg",
            Section::Scripts => "icons/code.svg",
            Section::Agents => "icons/bot.svg",
            Section::Shortcuts => "icons/keyboard.svg",
            Section::About => "icons/info.svg",
        }
    }
}

/// A setting changed in the dialog, for the workspace to apply and save.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Theme(SharedString),
    Appearance(Appearance),
    TabMode(TabMode),
    Motion(Motion),
    EnvironmentLine(bool),
    VimMode(bool),
    KeepHistory(bool),
    LanguageServers(bool),
    CheckForUpdates(bool),
    InstallUpdates(bool),
}

pub enum SettingsDialogEvent {
    Changed(Change),
    /// What agents may do with the open collection was asked for.
    Permissions,
    /// The new version was asked for.
    Restart,
    Close,
    /// Quit was pressed while the dialog was open.
    Quit,
}

/// A line about the last shortcut recorded.
struct Note {
    text: SharedString,
    refused: bool,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "each setting is an independent switch"
)]
pub struct SettingsDialog {
    focus: FocusHandle,
    /// The list of pages, where Up and Down change the page.
    nav_focus: FocusHandle,
    section: Section,
    theme: SharedString,
    appearance: Appearance,
    tab_mode: TabMode,
    motion: Motion,
    environment_line: bool,
    vim_mode: bool,
    keep_history: bool,
    language_servers: bool,
    search: Entity<InputState>,
    query: String,
    /// The command whose shortcut is being recorded.
    recording: Option<&'static str>,
    note: Option<Note>,
    error: Option<SharedString>,
    /// The Python that runs scripts, for all collections.
    python: Entity<PythonView>,
    agents: Entity<AgentsPage>,
    about: Entity<AboutPage>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsDialogEvent> for SettingsDialog {}

impl SettingsDialog {
    pub fn new(
        settings: &Settings,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<UserKeys>() {
            cx.set_global(UserKeys::default());
        }
        // Theme files may have been added or changed since they were read.
        if let Some(dir) = theme::user_dir() {
            theme::load_user_themes(&dir, cx);
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search by name or key"));
        let typed = cx.subscribe(&search, |this: &mut Self, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = input.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        });
        let this = cx.entity().downgrade();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(this) = this.upgrade() else { return };
            if this.read(cx).recording.is_some() {
                cx.stop_propagation();
                this.update(cx, |this, cx| this.record(event, window, cx));
            }
        });
        let error = cx
            .global::<UserKeys>()
            .path()
            .filter(|_| !cx.global::<UserKeys>().is_writable())
            .map(|path| {
                format!(
                    "Shortcut changes won't be saved: {} couldn't be read.",
                    crate::paths::display_path(path)
                )
                .into()
            });
        let python = cx.new(|cx| PythonView::for_all(window, cx));
        let python_notice = cx.subscribe(&python, |this: &mut Self, _, event, cx| {
            let PythonViewEvent::Notice(message) = event;
            this.set_error(Some(message.clone()), cx);
        });
        let agents = cx.new(AgentsPage::new);
        let agents_event = cx.subscribe(&agents, |this: &mut Self, _, event, cx| match event {
            AgentsPageEvent::Error(error) => this.set_error(error.clone(), cx),
            AgentsPageEvent::Shown => cx.notify(),
            AgentsPageEvent::Permissions => cx.emit(SettingsDialogEvent::Permissions),
        });
        let about = cx.new(|cx| AboutPage::new(settings, cx));
        let about_event = cx.subscribe(&about, |this: &mut Self, _, event, cx| match event {
            AboutPageEvent::CheckAtStart(on) => this.change(Change::CheckForUpdates(*on), cx),
            AboutPageEvent::Install(on) => this.change(Change::InstallUpdates(*on), cx),
            AboutPageEvent::Restart => cx.emit(SettingsDialogEvent::Restart),
        });
        Self {
            python,
            agents,
            about,
            focus: cx.focus_handle(),
            nav_focus: cx.focus_handle().tab_stop(true),
            section,
            theme: theme::active_name(cx),
            appearance: settings.appearance,
            tab_mode: settings.tab_mode,
            motion: settings.motion,
            environment_line: settings.environment_line,
            vim_mode: settings.vim_mode,
            keep_history: settings.keep_history,
            language_servers: settings.language_servers,
            search,
            query: String::new(),
            recording: None,
            note: None,
            error,
            _subscriptions: vec![typed, keys, python_notice, agents_event, about_event],
        }
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error.map(Into::into);
        cx.notify();
    }

    /// The name of the collection that is open.
    pub fn set_collection(&mut self, name: SharedString, cx: &mut Context<Self>) {
        self.agents.update(cx, |page, _| page.set_collection(name));
    }

    #[cfg(test)]
    pub fn agents(&self) -> Entity<AgentsPage> {
        self.agents.clone()
    }

    /// Leaves the agent about to be connected. Returns whether there was
    /// one.
    fn leave_connecting(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.section == Section::Agents
            && self.agents.update(cx, |page, cx| {
                let connecting = page.connecting().is_some();
                if connecting {
                    page.back(window, cx);
                }
                connecting
            })
    }

    /// Shows the page `step` places after the shown one, staying within
    /// the list.
    fn step(&mut self, step: isize, cx: &mut Context<Self>) {
        let at = Section::ALL
            .iter()
            .position(|s| *s == self.section)
            .unwrap_or(0);
        let last = Section::ALL.len() - 1;
        let to = at.saturating_add_signed(step).min(last);
        self.show(Section::ALL[to], cx);
    }

    pub fn show(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        self.recording = None;
        self.note = None;
        cx.notify();
    }

    #[cfg(test)]
    pub fn recording(&self) -> Option<&'static str> {
        self.recording
    }

    #[cfg(test)]
    pub fn note(&self) -> Option<&str> {
        self.note.as_ref().map(|n| n.text.as_ref())
    }

    fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        match &change {
            Change::Theme(name) => self.theme = name.clone(),
            Change::Appearance(appearance) => self.appearance = *appearance,
            Change::TabMode(mode) => self.tab_mode = *mode,
            Change::Motion(motion) => self.motion = *motion,
            Change::EnvironmentLine(on) => self.environment_line = *on,
            Change::VimMode(on) => self.vim_mode = *on,
            Change::KeepHistory(on) => self.keep_history = *on,
            Change::LanguageServers(on) => self.language_servers = *on,
            // The page keeps it.
            Change::CheckForUpdates(_) | Change::InstallUpdates(_) => {}
        }
        cx.emit(SettingsDialogEvent::Changed(change));
        cx.notify();
    }

    // ----- Shortcuts -----

    pub fn start_recording(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording = Some(id);
        self.note = None;
        // Out of the search box, so nothing shows a caret meanwhile.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            self.note = None;
            cx.notify();
        }
    }

    /// A key pressed while recording: Escape stops, Backspace leaves the
    /// command without a shortcut, anything else that can be a shortcut
    /// becomes its only one.
    fn record(&mut self, event: &KeystrokeEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(command) = self.recording.and_then(keymap::command) else {
            return;
        };
        let keystroke = &event.keystroke;
        if keystroke.key.is_empty() || keymap::is_modifier(&keystroke.key) {
            return;
        }
        let m = keystroke.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform || m.function);
        if plain && keystroke.key == "escape" {
            self.stop_recording(cx);
            return;
        }
        if plain && keystroke.key == "backspace" {
            self.change_keys(cx, |keys| keys.set(command, &[]));
            self.recording = None;
            self.note = None;
            return;
        }
        if let Some(why) = keymap::refusal(command, keystroke) {
            self.note = Some(Note {
                text: why.into(),
                refused: true,
            });
            cx.notify();
            return;
        }
        let key = keymap::key_of(keystroke);
        let mut lost = Vec::new();
        self.change_keys(cx, |keys| lost = keys.assign(command, &key));
        self.recording = None;
        self.note = lost.first().map(|other| Note {
            text: format!("{} was taken from “{}”.", key_label(&key), other.label).into(),
            refused: false,
        });
    }

    fn change_keys(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut UserKeys)) {
        change(cx.global_mut::<UserKeys>());
        keymap::apply(cx);
        if let Err(err) = cx.global::<UserKeys>().save() {
            self.error = Some(format!("Couldn't save the shortcuts: {err}").into());
        }
        cx.notify();
    }

    fn reset(&mut self, command: &'static Command, cx: &mut Context<Self>) {
        self.recording = None;
        self.note = None;
        self.change_keys(cx, |keys| keys.reset(command));
    }

    fn reset_all(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.note = None;
        self.change_keys(cx, UserKeys::reset_all);
    }

    /// The commands the search matches, by name or by key.
    fn matching(&self, cx: &App) -> Vec<&'static Command> {
        let keys = cx.global::<UserKeys>();
        COMMANDS
            .iter()
            .filter(|command| {
                self.query.is_empty()
                    || command.label.to_lowercase().contains(&self.query)
                    || keys.keys(command).iter().any(|key| {
                        key.contains(&self.query)
                            || key_label(key).to_lowercase().contains(&self.query)
                    })
            })
            .collect()
    }

    // ----- Rendering -----

    fn render_nav(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let keyboard = theme::in_use(&self.nav_focus, window);
        v_flex()
            .id("sections")
            .key_context(actions::SETTINGS_NAV)
            .track_focus(&self.nav_focus)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.show(Section::ALL[0], cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.show(Section::ALL[Section::ALL.len() - 1], cx);
            }))
            .role(Role::TabList)
            .aria_label("Settings")
            .aria_orientation(gpui::Orientation::Vertical)
            .w(px(NAV_WIDTH))
            .flex_none()
            .h_full()
            .py_3()
            .px_2()
            .gap_0p5()
            .bg(colors.panel)
            .rounded_l(ui::dialog::INNER_RADIUS)
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("Settings")
                    .px_2()
                    .pb_2()
                    .text_size(px(15.0))
                    .font_bold()
                    .child("Settings"),
            )
            .children(Section::ALL.into_iter().map(|section| {
                let selected = self.section == section;
                div()
                    .id(section.label())
                    .role(Role::Tab)
                    .aria_label(section.label())
                    .aria_selected(selected)
                    .h(px(32.0))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(theme::selected_row(true, keyboard, cx)).font_medium()
                    })
                    .when(!selected, |d| d.hover(|d| d.bg(theme.list_hover)))
                    .child(
                        Icon::empty()
                            .path(section.icon())
                            .size(px(15.0))
                            .text_color(if selected {
                                colors.accent_text
                            } else {
                                colors.text_secondary
                            }),
                    )
                    .child(section.label())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.show(section, cx);
                    }))
            }))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let actions: Option<AnyElement> = match self.section {
            Section::Appearance => theme::user_dir().map(|dir| {
                ui::button("themes-folder")
                    .small()
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .label("Themes folder")
                    .on_click(move |_: &ClickEvent, _, cx| {
                        if std::fs::create_dir_all(&dir).is_ok() {
                            cx.open_with_system(&dir);
                        }
                    })
                    .into_any_element()
            }),
            Section::Editor | Section::Scripts | Section::Agents | Section::About => None,
            Section::Shortcuts => Some(
                ui::button("reset-all")
                    .small()
                    .ghost()
                    .icon(Icon::empty().path("icons/rotate-ccw.svg"))
                    .label("Reset all")
                    .inactive(!cx.global::<UserKeys>().any_changed())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.reset_all(cx)))
                    .into_any_element(),
            ),
        };
        let connecting = (self.section == Section::Agents)
            .then(|| self.agents.read(cx).connecting())
            .flatten();
        let title = match connecting {
            Some(program) => format!("Connect {}", program.name()).into(),
            None => SharedString::from(self.section.label()),
        };
        h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .pl_6()
            .pr_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .text_size(px(15.0))
                    .font_semibold()
                    .child(title),
            )
            .children(actions)
            .child(
                ui::button("close")
                    .small()
                    .ghost()
                    .icon(IconName::Close)
                    .tooltip("Close")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.emit(SettingsDialogEvent::Close);
                    })),
            )
    }

    fn render_error(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let error = self.error.clone()?;
        let theme = cx.theme();
        Some(
            h_flex()
                .mx_6()
                .mt_4()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.red_light)
                .text_size(px(12.5))
                .child(Icon::new(IconName::TriangleAlert).text_color(theme.danger))
                .child(div().flex_1().min_w_0().child(error)),
        )
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().mode.is_dark();
        let cards: Vec<AnyElement> = theme::families(cx)
            .iter()
            .enumerate()
            .map(|(ix, family)| {
                let name = family.name.clone();
                let selected = name == self.theme;
                let tip = family
                    .file
                    .as_ref()
                    .map(|file| SharedString::from(crate::paths::display_path(file)));
                card(("theme", ix), name.clone(), selected, cx)
                    .child(theme_sample(family.preview(dark)))
                    .child(card_label(name.clone(), selected, cx))
                    .when_some(tip, |d, tip| {
                        d.tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.theme != name {
                            this.change(Change::Theme(name.clone()), cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let problems: Vec<String> = theme::problems(cx).to_vec();
        v_flex()
            .gap_7()
            .child(field("Mode").child(h_flex().child(self.render_appearance_switch(cx))))
            .child(field("Zoom").child(Self::render_zoom(cx)))
            .child(field("Motion").child(h_flex().child(self.render_motion_switch(cx))))
            .child(
                field("Environment").child(
                    ui::switch("environment-line")
                        .checked(self.environment_line)
                        .label("Show the environment's color under the header")
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.change(Change::EnvironmentLine(*on), cx);
                        })),
                ),
            )
            .child(
                field("Theme")
                    .child(
                        choices("themes", "Theme")
                            .flex_wrap()
                            .gap_3()
                            .children(cards),
                    )
                    .when(!problems.is_empty(), |d| {
                        let theme = cx.theme();
                        d.child(
                            v_flex()
                                .mt_1()
                                .gap_1()
                                .px_3()
                                .py_2()
                                .rounded(theme.radius)
                                .bg(theme.red_light)
                                .text_size(px(12.5))
                                .children(problems.into_iter().map(|problem| {
                                    h_flex()
                                        .gap_2()
                                        .items_start()
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .size(px(14.0))
                                                .mt(px(2.0))
                                                .text_color(theme.danger),
                                        )
                                        .child(div().flex_1().min_w_0().child(problem))
                                })),
                        )
                    }),
            )
    }

    /// System, Light and Dark side by side.
    fn render_appearance_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        choices("appearance", "Mode")
            .p_0p5()
            .gap_0p5()
            .rounded(theme.radius)
            .bg(colors.field)
            .border_1()
            .border_color(theme.border)
            .children(
                [Appearance::System, Appearance::Light, Appearance::Dark]
                    .into_iter()
                    .map(|appearance| {
                        let selected = self.appearance == appearance;
                        let icon = match appearance {
                            Appearance::System => Icon::empty().path("icons/sun-moon.svg"),
                            Appearance::Light => Icon::new(IconName::Sun),
                            Appearance::Dark => Icon::new(IconName::Moon),
                        };
                        choice(
                            h_flex().id(appearance.label()),
                            appearance.label(),
                            selected,
                        )
                        .h(px(28.0))
                        .px_3()
                        .gap_1p5()
                        .rounded(theme.radius - px(2.0))
                        .text_size(px(12.5))
                        .cursor_pointer()
                        .when(selected, |d| {
                            d.bg(theme.background)
                                .font_medium()
                                .shadow(ring(theme.border, 1.0))
                        })
                        .when(!selected, |d| {
                            d.text_color(colors.text_secondary)
                                .hover(|d| d.text_color(theme.foreground))
                        })
                        .child(icon.size(px(14.0)))
                        .child(appearance.label())
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                if this.appearance != appearance {
                                    this.change(Change::Appearance(appearance), cx);
                                }
                            },
                        ))
                    }),
            )
    }

    /// The zoom between the buttons that change it.
    fn render_zoom(cx: &Context<Self>) -> impl IntoElement + use<> {
        let zoom = crate::zoom::current(cx);
        h_flex()
            .gap_1()
            .child(
                ui::button("zoom-out")
                    .icon(IconName::Minus)
                    .tooltip_with_action("Zoom out", &ZoomOut, None)
                    .inactive(zoom.smaller().is_none())
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(ZoomOut), cx);
                    }),
            )
            .child(
                div()
                    .w(px(52.0))
                    .text_center()
                    .text_size(px(13.0))
                    .child(zoom.label()),
            )
            .child(
                ui::button("zoom-in")
                    .debug_selector(|| "zoom-in".to_owned())
                    .icon(IconName::Plus)
                    .tooltip_with_action("Zoom in", &ZoomIn, None)
                    .inactive(zoom.larger().is_none())
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(ZoomIn), cx);
                    }),
            )
            .when(!zoom.is_default(), |d| {
                d.child(
                    ui::button("zoom-reset")
                        .debug_selector(|| "zoom-reset".to_owned())
                        .ghost()
                        .label("Reset")
                        .on_click(|_: &ClickEvent, window, cx| {
                            window.dispatch_action(Box::new(ResetZoom), cx);
                        }),
                )
            })
    }

    /// System, Reduced and Full side by side.
    fn render_motion_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        choices("motion", "Motion")
            .p_0p5()
            .gap_0p5()
            .rounded(theme.radius)
            .bg(colors.field)
            .border_1()
            .border_color(theme.border)
            .children(
                [Motion::System, Motion::Reduced, Motion::Full]
                    .into_iter()
                    .map(|motion| {
                        let selected = self.motion == motion;
                        choice(h_flex().id(motion.label()), motion.label(), selected)
                            .h(px(28.0))
                            .px_3()
                            .rounded(theme.radius - px(2.0))
                            .text_size(px(12.5))
                            .cursor_pointer()
                            .when(selected, |d| {
                                d.bg(theme.background)
                                    .font_medium()
                                    .shadow(ring(theme.border, 1.0))
                            })
                            .when(!selected, |d| {
                                d.text_color(colors.text_secondary)
                                    .hover(|d| d.text_color(theme.foreground))
                            })
                            .child(motion.label())
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if this.motion != motion {
                                    this.change(Change::Motion(motion), cx);
                                }
                            }))
                    }),
            )
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let modes = [
            (TabMode::Tabs, "Tabs"),
            (TabMode::Preview, "Preview tab"),
            (TabMode::None, "No tabs"),
        ];
        let cards: Vec<AnyElement> = modes
            .into_iter()
            .map(|(mode, label)| {
                let selected = self.tab_mode == mode;
                card(label, label, selected, cx)
                    .w(px(176.0))
                    .child(mode_sample(mode, cx))
                    .child(card_label(label.into(), selected, cx))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.tab_mode != mode {
                            this.change(Change::TabMode(mode), cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        v_flex()
            .gap_7()
            .child(
                field("How requests open").child(
                    choices("tab-modes", "How requests open")
                        .gap_3()
                        .children(cards),
                ),
            )
            .child(
                field("Keys").child(
                    ui::switch("vim-mode")
                        .checked(self.vim_mode)
                        .label("Vim keys in the code editors")
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.change(Change::VimMode(*on), cx);
                        })),
                ),
            )
            .child(
                field("History").child(
                    ui::switch("keep-history")
                        .checked(self.keep_history)
                        .label("Keep the requests you send on this computer")
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.change(Change::KeepHistory(*on), cx);
                        })),
                ),
            )
    }

    fn render_scripts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_7()
            .child(field("Python").child(self.python.clone()))
            .child(
                field("Completion").child(
                    ui::switch("language-servers")
                        .checked(self.language_servers)
                        .label("Use the language servers installed on this computer")
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.change(Change::LanguageServers(*on), cx);
                        })),
                ),
            )
    }

    /// The search box and the note about the last key recorded, above the
    /// list.
    fn render_shortcuts_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = *theme::colors(cx);
        let theme = cx.theme();
        let note = self.note.as_ref().map(|note| {
            h_flex()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(theme.radius)
                .bg(if note.refused {
                    theme.red_light
                } else {
                    colors.selected
                })
                .text_size(px(12.5))
                .child(
                    Icon::new(if note.refused {
                        IconName::TriangleAlert
                    } else {
                        IconName::Info
                    })
                    .size(px(14.0))
                    .text_color(if note.refused {
                        theme.danger
                    } else {
                        colors.accent_text
                    }),
                )
                .child(note.text.clone())
        });
        v_flex()
            .gap_3()
            .px_6()
            .pt_5()
            .pb_2()
            .child(
                ui::input(&self.search)
                    .prefix(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(14.0))
                            .text_color(colors.text_secondary),
                    )
                    .cleanable(true),
            )
            .children(note)
            .into_any_element()
    }

    fn render_shortcut_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = *theme::colors(cx);
        let matching = self.matching(cx);
        let mut list: Vec<AnyElement> = Vec::new();
        for group in Group::ALL {
            let commands: Vec<&'static Command> = matching
                .iter()
                .copied()
                .filter(|c| c.group == group)
                .collect();
            if commands.is_empty() {
                continue;
            }
            list.push(
                div()
                    .px_3()
                    .pt(px(if list.is_empty() { 0.0 } else { 18.0 }))
                    .pb_1p5()
                    .text_size(px(11.5))
                    .font_semibold()
                    .text_color(colors.text_secondary)
                    .child(group.label())
                    .into_any_element(),
            );
            for command in commands {
                list.push(self.render_shortcut(command, cx).into_any_element());
            }
        }
        let empty = list.is_empty().then(|| {
            div()
                .py_10()
                .text_center()
                .text_color(colors.text_secondary)
                .child(format!("No shortcuts match “{}”.", self.query))
        });
        v_flex().children(list).children(empty)
    }

    fn render_shortcut(
        &self,
        command: &'static Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let keys = cx.global::<UserKeys>();
        let current = keys.keys(command);
        let changed = keys.is_changed(command);
        let recording = self.recording == Some(command.id);
        let defaults = command
            .defaults
            .iter()
            .map(|k| key_label(k))
            .collect::<Vec<_>>()
            .join(", ");
        let caps: AnyElement = if recording {
            div()
                .text_size(px(12.5))
                .text_color(colors.accent_text)
                .child("Press a shortcut…")
                .into_any_element()
        } else if current.is_empty() {
            div()
                .text_size(px(12.5))
                .text_color(theme.muted_foreground)
                .child("None")
                .into_any_element()
        } else {
            h_flex()
                .gap_1()
                .children(
                    current
                        .iter()
                        .filter_map(|key| keymap::keystroke(key))
                        .map(Kbd::new),
                )
                .into_any_element()
        };
        h_flex()
            .id(command.id)
            .h(px(38.0))
            .px_3()
            .gap_2()
            .rounded(theme.radius)
            .hover(|d| d.bg(theme.list_hover))
            .child(div().flex_1().min_w_0().truncate().child(command.label))
            .when(changed && !recording, |d| {
                d.child(
                    ui::button(SharedString::from(format!("reset-{}", command.id)))
                        .xsmall()
                        .ghost()
                        .icon(Icon::empty().path("icons/rotate-ccw.svg"))
                        .tooltip(if defaults.is_empty() {
                            "Reset".to_owned()
                        } else {
                            format!("Reset to {defaults}")
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.reset(command, cx);
                        })),
                )
            })
            .child(
                h_flex()
                    .id(SharedString::from(format!("keys-{}", command.id)))
                    .role(Role::Button)
                    .aria_label(format!("Shortcut for {}", command.label))
                    .aria_description(if recording {
                        "Press a shortcut".to_owned()
                    } else if current.is_empty() {
                        "None".to_owned()
                    } else {
                        current
                            .iter()
                            .map(|k| key_label(k))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .h(px(28.0))
                    .px_2()
                    .rounded(theme.radius)
                    .border_1()
                    .cursor_pointer()
                    .when(recording, |d| {
                        d.border_color(theme.ring)
                            .bg(colors.selected)
                            .shadow(ring(theme.ring.opacity(0.25), 2.0))
                    })
                    .when(!recording, |d| {
                        d.border_color(gpui::transparent_black())
                            .hover(|d| d.border_color(theme.border).bg(colors.field))
                    })
                    .child(caps)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if this.recording == Some(command.id) {
                            this.stop_recording(cx);
                        } else {
                            this.start_recording(command.id, window, cx);
                        }
                    })),
            )
    }
}

/// A labelled group of settings.
fn field(label: &'static str) -> Div {
    v_flex()
        .gap_2p5()
        .child(div().text_size(px(13.0)).font_semibold().child(label))
}

/// A row of choices of which one is chosen, named for screen readers.
fn choices(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    h_flex().id(id).role(Role::RadioGroup).aria_label(label)
}

/// One of the [`choices`], named and marked chosen for screen readers.
fn choice(
    element: gpui::Stateful<Div>,
    label: impl Into<SharedString>,
    selected: bool,
) -> gpui::Stateful<Div> {
    element
        .role(Role::RadioButton)
        .aria_label(label)
        .aria_toggled(if selected {
            Toggled::True
        } else {
            Toggled::False
        })
}

/// A choice drawn as a picture with its name under it.
fn card(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> gpui::Stateful<Div> {
    let theme = cx.theme();
    choice(v_flex().id(id.into()), label, selected)
        .w(px(CARD_WIDTH))
        .flex_none()
        .rounded(theme.radius_lg)
        .overflow_hidden()
        .border_1()
        .cursor_pointer()
        .when(selected, |d| {
            d.border_color(theme.ring).shadow(ring(theme.ring, 1.0))
        })
        .when(!selected, |d| {
            d.border_color(theme.border)
                .hover(|d| d.border_color(theme.muted_foreground))
        })
}

fn card_label(label: SharedString, selected: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    h_flex()
        .h(px(32.0))
        .px_2p5()
        .gap_1p5()
        .border_t_1()
        .border_color(theme.border)
        .bg(colors.panel)
        .text_size(px(12.5))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(selected, gpui_component::StyledExt::font_medium)
                .child(label),
        )
        .when(selected, |d| {
            d.child(
                Icon::new(IconName::Check)
                    .size(px(14.0))
                    .text_color(colors.accent_text),
            )
        })
}

/// A solid outline `width` wide around an element, outside its border.
fn ring(color: Hsla, width: f32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color,
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(width),
        inset: false,
    }]
}

/// A short rounded bar, standing for a line of text.
fn bar(width: f32, color: Hsla) -> Div {
    div().w(px(width)).h(px(4.0)).rounded_full().bg(color)
}

/// A small window in a theme's colours: the sidebar, a request line and a
/// few lines of a body.
fn theme_sample(p: &Preview) -> impl IntoElement {
    h_flex()
        .h(px(SAMPLE_HEIGHT))
        .w_full()
        .items_start()
        .bg(p.background)
        .child(
            v_flex()
                .w(px(38.0))
                .h_full()
                .flex_none()
                .pt(px(9.0))
                .px(px(5.0))
                .gap(px(5.0))
                .bg(p.panel)
                .border_r_1()
                .border_color(p.border)
                .child(bar(20.0, p.secondary.opacity(0.55)))
                .child(
                    div()
                        .h(px(9.0))
                        .w_full()
                        .rounded(px(2.0))
                        .bg(p.selected)
                        .flex()
                        .items_center()
                        .px(px(3.0))
                        .child(bar(16.0, p.foreground.opacity(0.8))),
                )
                .child(bar(22.0, p.secondary.opacity(0.55)))
                .child(bar(14.0, p.secondary.opacity(0.55))),
        )
        .child(
            v_flex()
                .flex_1()
                .p(px(8.0))
                .gap(px(7.0))
                .child(
                    h_flex()
                        .gap(px(4.0))
                        .child(
                            h_flex()
                                .flex_1()
                                .h(px(12.0))
                                .px(px(4.0))
                                .gap(px(4.0))
                                .rounded(px(3.0))
                                .border_1()
                                .border_color(p.border)
                                .bg(p.panel)
                                .child(bar(12.0, p.method_get))
                                .child(bar(26.0, p.secondary.opacity(0.6))),
                        )
                        .child(div().w(px(18.0)).h(px(12.0)).rounded(px(3.0)).bg(p.accent)),
                )
                .child(
                    h_flex()
                        .gap(px(3.0))
                        .child(bar(10.0, p.keyword))
                        .child(bar(30.0, p.string)),
                )
                .child(
                    h_flex()
                        .gap(px(3.0))
                        .pl(px(6.0))
                        .child(bar(16.0, p.foreground.opacity(0.7)))
                        .child(bar(14.0, p.method_post)),
                )
                .child(
                    h_flex()
                        .gap(px(3.0))
                        .pl(px(6.0))
                        .child(bar(12.0, p.foreground.opacity(0.7)))
                        .child(bar(22.0, p.string)),
                ),
        )
}

/// How the request area looks with each way of opening requests.
fn mode_sample(mode: TabMode, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    let faint = colors.text_secondary.opacity(0.45);
    let tab = |kind: u8| {
        // 0: the tab shown, 1: another tab, 2: a preview tab.
        h_flex()
            .h(px(14.0))
            .w(px(34.0))
            .px(px(5.0))
            .rounded_t(px(3.0))
            .when(kind == 0, |d| d.bg(theme.background))
            .child(bar(
                if kind == 2 { 18.0 } else { 22.0 },
                match kind {
                    0 => theme.foreground.opacity(0.75),
                    2 => colors.text_secondary.opacity(0.35),
                    _ => faint,
                },
            ))
    };
    let strip = match mode {
        TabMode::Tabs => h_flex()
            .items_end()
            .child(tab(0))
            .child(tab(1))
            .child(tab(1)),
        TabMode::Preview => h_flex()
            .items_end()
            .child(tab(1))
            .child(tab(0))
            .child(tab(2)),
        TabMode::None => h_flex()
            .h(px(14.0))
            .gap(px(2.0))
            .child(
                Icon::new(IconName::ChevronLeft)
                    .size(px(10.0))
                    .text_color(colors.text_secondary),
            )
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(px(10.0))
                    .text_color(faint),
            )
            .child(div().w(px(4.0)))
            .child(bar(34.0, faint)),
    };
    v_flex()
        .h(px(SAMPLE_HEIGHT))
        .w_full()
        .bg(theme.background)
        .child(
            div()
                .flex_none()
                .pt(px(6.0))
                .px(px(8.0))
                .bg(colors.panel)
                .border_b_1()
                .border_color(theme.border)
                .when(mode == TabMode::None, |d| d.pb(px(4.0)))
                .child(strip),
        )
        .child(
            v_flex()
                .p(px(9.0))
                .gap(px(7.0))
                .child(
                    h_flex()
                        .gap(px(4.0))
                        .child(bar(14.0, colors.method_get))
                        .child(bar(62.0, faint)),
                )
                .child(bar(44.0, faint))
                .child(bar(70.0, faint))
                .child(bar(32.0, faint)),
        )
}

/// A key as it is shown, such as "Ctrl+Shift+E".
fn key_label(key: &str) -> String {
    keymap::keystroke(key).map_or_else(|| key.to_owned(), |k| Kbd::format(&k))
}

impl Focusable for SettingsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (window.viewport_size().height - px(96.0)).min(px(MAX_HEIGHT));
        let bar = (self.section == Section::Shortcuts).then(|| self.render_shortcuts_bar(cx));
        let content = match self.section {
            Section::Appearance => self.render_appearance(cx).into_any_element(),
            Section::Editor => self.render_editor(cx).into_any_element(),
            Section::Scripts => self.render_scripts(cx).into_any_element(),
            Section::Agents => self.agents.clone().into_any_element(),
            Section::About => self.about.clone().into_any_element(),
            Section::Shortcuts => self.render_shortcut_list(cx).into_any_element(),
        };
        h_flex()
            .id("settings")
            .key_context(actions::SETTINGS)
            .track_focus(&self.focus)
            .w_full()
            .h(height)
            .overflow_hidden()
            .rounded(ui::dialog::INNER_RADIUS)
            .on_action(cx.listener(|this, _: &CloseDialog, window, cx| {
                if this.recording.is_none() && !this.leave_connecting(window, cx) {
                    cx.emit(SettingsDialogEvent::Close);
                }
            }))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if !this.leave_connecting(window, cx) {
                    cx.emit(SettingsDialogEvent::Close);
                }
            }))
            // The dialog sits outside the workspace, so quitting is passed
            // on from here.
            .on_action(cx.listener(|_, _: &Quit, _, cx| {
                cx.emit(SettingsDialogEvent::Quit);
            }))
            .child(self.render_nav(window, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_header(cx))
                    .children(self.render_error(cx))
                    .children(bar)
                    .child(
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_6()
                            .py_5()
                            .when(self.section == Section::Shortcuts, gpui::Styled::pt_2)
                            .child(content),
                    ),
            )
    }
}

/// Opens the Settings dialog over the window, at `section`. The caller
/// applies [`SettingsDialogEvent::Changed`] and closes the dialog on the
/// other events.
pub fn open_dialog(
    settings: &Settings,
    section: Section,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SettingsDialog> {
    let dialog = cx.new(|cx| SettingsDialog::new(settings, section, window, cx));
    let content = dialog.clone();
    ui::open_dialog(window, cx, move |d, _, _| {
        d.w(px(WIDTH))
            .p_0()
            .close_button(false)
            .keyboard(false)
            // A click outside: the workspace closes it.
            .on_cancel({
                let dialog = content.clone();
                move |_, _, cx| {
                    dialog.update(cx, |_, cx| cx.emit(SettingsDialogEvent::Close));
                    false
                }
            })
            .child(content.clone())
    });
    let focus = dialog.read(cx).nav_focus.clone();
    window.focus(&focus, cx);
    dialog
}

#[cfg(test)]
mod ui_tests;
