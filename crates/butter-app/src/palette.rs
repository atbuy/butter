//! The command palette: one field over the requests of the collection and
//! the commands that can run now, with a preview of what is selected and
//! buttons for what can be done with it.
//!
//! The workspace says what there is to show in a [`Setup`] and does what is
//! chosen, told through a [`PaletteEvent`]. Only the rows on screen are drawn,
//! and the texts searched are dropped with the palette.

mod search;

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use butter_core::collection::{Collection, Folder, Node, format_name};
use butter_core::http::{format_duration, format_size, status_reason};
use butter_core::model::Request;
use butter_core::snippet::{self, Language};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FontWeight, HighlightStyle, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState, MoveDown, MovePageDown, MovePageUp, MoveUp};
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme as _, Icon, h_flex, v_flex};
use jiff::Zoned;

use crate::actions::{OpenPalette, PALETTE, SendRequest};
use crate::editor::Editor;
use crate::engine::Outcome;
use crate::env_color;
use crate::history_list::{day_label, local_millis};
use crate::keymap::{self, Command};
use crate::response_panel::{error_title, status_color, status_text};
use crate::session::Session;
use crate::sidebar::{Target, method_label};
use crate::theme;
use crate::ui;
use search::{Details, Index, Marks};

const WIDTH: f32 = 860.0;
const PREVIEW_WIDTH: f32 = 320.0;
/// In a window narrower than this, the list takes the preview's place.
const PREVIEW_FROM: f32 = 800.0;
const FIELD_HEIGHT: f32 = 48.0;
const LIST_HEIGHT: f32 = 408.0;
const STRIP_HEIGHT: f32 = 53.0;
const ROW_HEIGHT: f32 = 34.0;
const LIST_PADDING: f32 = 6.0;
/// How many recent requests are offered before anything is typed.
const RECENT: usize = 5;
/// How much of the docs the preview shows.
const DOCS_LINES: usize = 6;

/// What a command is about, which is also its heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// The selected or shown request or folder.
    Target,
    /// The tab shown, when that is something else.
    Tab,
    Collection,
    App,
}

/// A command that can run now.
pub struct Offer {
    pub command: &'static Command,
    pub label: SharedString,
    pub area: Area,
    pub icon: &'static str,
    /// For a choice: whether it is on.
    pub on: Option<bool>,
}

/// An open collection and what the palette takes from it.
pub struct Opened {
    pub collection: Arc<Collection>,
    pub session: Entity<Session>,
    pub editor: Entity<Editor>,
    /// The folder a new request goes in.
    pub new_in: PathBuf,
}

/// What the palette offers.
pub struct Setup {
    pub opened: Option<Opened>,
    /// What the commands of [`Area::Target`] act on.
    pub target: Option<Target>,
    /// The shown tab's name.
    pub tab: SharedString,
    pub offers: Vec<Offer>,
}

/// What was chosen. The palette is still open then.
pub enum PaletteEvent {
    Open(PathBuf),
    Send(PathBuf),
    CopyAsCurl(PathBuf),
    /// Run this command, on this target when it is about it.
    Run {
        command: &'static Command,
        target: Option<Target>,
    },
    /// Make a request with this name.
    Create(String),
}

/// A request as the list shows it.
struct Entry {
    path: PathBuf,
    name: SharedString,
    folder: SharedString,
    url: SharedString,
    method: Option<butter_core::model::Method>,
}

impl Entry {
    fn details(&self) -> Details<'_> {
        Details {
            method: self
                .method
                .map_or(["", ""], |m| [m.as_str(), method_label(m)]),
            folder: &self.folder,
            url: &self.url,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Recent,
    Heading(Area),
    Request(usize),
    Offer(usize),
    /// Make a request with the name typed.
    New,
}

impl Row {
    fn is_heading(self) -> bool {
        matches!(self, Row::Recent | Row::Heading(_))
    }
}

pub struct Palette {
    setup: Setup,
    requests: Vec<Entry>,
    /// The requests, then the commands.
    index: Index,
    recent: Vec<usize>,
    input: Entity<InputState>,
    words: Vec<String>,
    rows: Vec<Row>,
    selected: usize,
    scroll: UniformListScrollHandle,
    /// What the selected "Copy as" command would copy, or why it can't.
    code: Option<Result<SharedString, SharedString>>,
    writing: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<PaletteEvent> for Palette {}

/// Opens the palette over the window. Whoever opens it closes it when
/// something is chosen.
pub fn open_dialog(setup: Setup, window: &mut Window, cx: &mut App) -> Entity<Palette> {
    let palette = cx.new(|cx| Palette::new(setup, window, cx));
    let content = palette.clone();
    ui::open_dialog(window, cx, move |d, _, _| {
        d.w(px(WIDTH)).p_0().child(content.clone())
    });
    let input = palette.read(cx).input.clone();
    input.update(cx, |input, cx| input.focus(window, cx));
    palette
}

/// The names of `folders`, outermost first.
fn folder_names<'a>(folders: impl IntoIterator<Item = &'a Folder>) -> String {
    let names: Vec<&str> = folders.into_iter().map(|f| f.name.as_str()).collect();
    names.join(" / ")
}

/// The path of a URL that starts with a variable, such as `{{baseUrl}}`: the
/// part that tells requests apart.
fn short_url(url: &str) -> &str {
    let rest = url
        .strip_prefix("{{")
        .and_then(|rest| rest.split_once("}}"))
        .map_or(url, |(_, rest)| rest);
    if rest.is_empty() { url } else { rest }
}

/// The first paragraph of a request's docs, headings left out.
fn docs_start(docs: &str) -> Option<String> {
    let text = docs
        .split("\n\n")
        .map(|paragraph| {
            let lines: Vec<&str> = paragraph
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .collect();
            lines.join(" ")
        })
        .find(|paragraph| !paragraph.is_empty())?;
    Some(text.replace(['`', '*'], ""))
}

/// How the last send of a request ended.
struct LastSend {
    when: String,
    /// The status, or why there is none.
    result: String,
    status: Option<u16>,
    time: Option<Duration>,
    size: Option<usize>,
}

fn when(millis: u64) -> String {
    let when = local_millis(millis);
    format!(
        "{}, {}",
        day_label(&when, &Zoned::now()),
        when.strftime("%H:%M")
    )
}

impl Palette {
    fn new(setup: Setup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut requests = Vec::new();
        let mut recent = Vec::new();
        if let Some(opened) = &setup.opened {
            for (folders, entry) in opened.collection.requests() {
                requests.push(Entry {
                    path: entry.path.clone(),
                    name: entry.request.name.clone().into(),
                    folder: folder_names(folders).into(),
                    url: short_url(&entry.request.url).to_owned().into(),
                    method: entry.request.method,
                });
            }
            let shown = opened.editor.read(cx).active_request(cx);
            let seen = opened.editor.read(cx).seen_requests(cx);
            let places: HashMap<&Path, usize> = requests
                .iter()
                .enumerate()
                .map(|(ix, r)| (r.path.as_path(), ix))
                .collect();
            let sent = opened.session.read(cx).history().iter();
            for path in seen.into_iter().chain(sent.map(|s| PathBuf::from(&s.path))) {
                if recent.len() == RECENT {
                    break;
                }
                if Some(&path) != shown.as_ref()
                    && let Some(&ix) = places.get(path.as_path())
                    && !recent.contains(&ix)
                {
                    recent.push(ix);
                }
            }
        }
        let mut index = Index::default();
        for entry in &requests {
            index.add(&entry.name, entry.details());
        }
        for offer in &setup.offers {
            index.add(&offer.label, Details::default());
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if setup.opened.is_some() {
                "Search requests and commands"
            } else {
                "Search commands"
            })
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, input, event, _, cx| match event {
                InputEvent::Change => {
                    this.words = search::words(&input.read(cx).value());
                    this.rebuild(cx);
                }
                // Ctrl+Enter is a shortcut of its own.
                InputEvent::PressEnter {
                    secondary: false, ..
                } => this.choose(cx),
                _ => {}
            });
        let mut this = Self {
            setup,
            requests,
            index,
            recent,
            input,
            words: Vec::new(),
            rows: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            code: None,
            writing: Task::ready(()),
            _subscription: subscription,
        };
        this.rebuild(cx);
        this
    }

    // ----- Rows -----

    /// The rows for what is typed, the best match selected.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        if self.words.is_empty() {
            if !self.recent.is_empty() {
                self.rows.push(Row::Recent);
                self.rows
                    .extend(self.recent.iter().map(|ix| Row::Request(*ix)));
            }
            for area in [Area::Target, Area::Tab, Area::Collection, Area::App] {
                let start = self.rows.len();
                self.rows.push(Row::Heading(area));
                let offers = self.setup.offers.iter().enumerate();
                self.rows.extend(
                    offers
                        .filter(|(_, o)| o.area == area)
                        .map(|(ix, _)| Row::Offer(ix)),
                );
                if self.rows.len() == start + 1 {
                    self.rows.pop();
                }
            }
        } else {
            let requests = self.requests.len();
            self.rows
                .extend(self.index.search(&self.words).into_iter().map(|ix| {
                    if ix < requests {
                        Row::Request(ix)
                    } else {
                        Row::Offer(ix - requests)
                    }
                }));
            if self.rows.is_empty() && self.setup.opened.is_some() {
                self.rows.push(Row::New);
            }
        }
        let first = self.rows.iter().position(|r| !r.is_heading());
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.select(first.unwrap_or(0), cx);
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.write_code(cx);
        cx.notify();
    }

    /// Selects the row `by` rows away, or the last one before the end.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1);
        let to = self.selected.saturating_add_signed(by).min(last);
        // Past a heading, on in the same direction; at the top, back.
        let row = |ix: &usize| !self.rows[*ix].is_heading();
        let found = if by < 0 {
            (0..=to).rev().find(row)
        } else {
            (to..self.rows.len()).find(row)
        };
        let Some(ix) = found else {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
            return;
        };
        // A heading comes into view with its first row.
        let shown = if ix > 0 && self.rows[ix - 1].is_heading() {
            ix - 1
        } else {
            ix
        };
        self.scroll.scroll_to_item(shown, ScrollStrategy::Nearest);
        self.select(ix, cx);
    }

    /// The rows Page Up and Page Down move by.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a dialog holds far fewer rows"
    )]
    fn page(window: &Window) -> isize {
        (body_height(window) / ROW_HEIGHT) as isize - 1
    }

    fn selected_row(&self) -> Option<Row> {
        self.rows
            .get(self.selected)
            .copied()
            .filter(|r| !r.is_heading())
    }

    fn typed(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_owned()
    }

    // ----- Choosing -----

    /// Does what the main button says.
    fn choose(&mut self, cx: &mut Context<Self>) {
        match self.selected_row() {
            Some(Row::Request(ix)) => {
                cx.emit(PaletteEvent::Open(self.requests[ix].path.clone()));
            }
            Some(Row::Offer(ix)) => {
                let offer = &self.setup.offers[ix];
                cx.emit(PaletteEvent::Run {
                    command: offer.command,
                    target: self
                        .setup
                        .target
                        .clone()
                        .filter(|_| offer.area == Area::Target),
                });
            }
            Some(Row::New) => cx.emit(PaletteEvent::Create(self.typed(cx))),
            _ => {}
        }
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if let Some(Row::Request(ix)) = self.selected_row() {
            cx.emit(PaletteEvent::Send(self.requests[ix].path.clone()));
        }
    }

    // ----- What is selected -----

    /// The request at `path`, with its unsaved edits.
    fn request(&self, path: &Path, cx: &App) -> Option<Request> {
        self.setup
            .opened
            .as_ref()?
            .editor
            .read(cx)
            .request_as_edited(path, cx)
    }

    /// The language the selected command copies in, and the request.
    fn copies(&self) -> Option<(Language, &Path)> {
        let Some(Row::Offer(ix)) = self.selected_row() else {
            return None;
        };
        let language = copy_language(self.setup.offers[ix].command.id)?;
        match self.setup.target.as_ref()? {
            Target::Request(path) => Some((language, path)),
            _ => None,
        }
    }

    /// Writes the code the selected command would copy, off the UI thread.
    /// Secrets are never shown here, even when the copy will have them.
    fn write_code(&mut self, cx: &mut Context<Self>) {
        self.code = None;
        self.writing = Task::ready(());
        let Some((language, path)) = self.copies() else {
            return;
        };
        let (Some(request), Some(opened)) = (self.request(path, cx), &self.setup.opened) else {
            return;
        };
        let options = snippet::Options {
            language,
            fill_variables: crate::copy_code::choices(cx).fill_variables,
            show_secrets: false,
        };
        let job = opened.session.read(cx).job(path, request);
        self.writing = cx.spawn(async move |this, cx| {
            let code = cx
                .background_spawn(async move { crate::engine::write_code(&job, options) })
                .await;
            this.update(cx, |this, cx| {
                this.code = Some(code.map(Into::into).map_err(Into::into));
                cx.notify();
            })
            .ok();
        });
    }

    /// How the last send of the request at `path` ended: from its tab, or
    /// from the history.
    fn last_send(&self, path: &Path, cx: &App) -> Option<LastSend> {
        let opened = self.setup.opened.as_ref()?;
        let here = opened
            .editor
            .read(cx)
            .request_view(path, cx)
            .and_then(|view| view.read(cx).latest());
        if let Some(latest) = here {
            let started = latest.started.duration_since(UNIX_EPOCH).ok()?;
            let when = when(u64::try_from(started.as_millis()).ok()?);
            match &latest.sent.outcome {
                Outcome::Response(exchange) => {
                    let response = exchange.response();
                    return Some(LastSend {
                        when,
                        result: status_text(response.status, &response.reason),
                        status: Some(response.status),
                        time: Some(exchange.total_time()),
                        size: Some(response.body.len()),
                    });
                }
                Outcome::NotSent(err) => {
                    return Some(LastSend {
                        when,
                        result: error_title(err.kind).to_owned(),
                        status: None,
                        time: None,
                        size: None,
                    });
                }
                Outcome::NotPrepared(_) => {}
            }
        }
        let sent = opened
            .session
            .read(cx)
            .history()
            .iter()
            .find(|s| Path::new(&s.path) == path)?;
        Some(LastSend {
            when: when(sent.time),
            result: match (sent.status, sent.error) {
                (Some(status), _) => status_text(status, status_reason(status)),
                (None, Some(kind)) => error_title(kind).to_owned(),
                (None, None) => "No response".to_owned(),
            },
            status: sent.status,
            time: sent.status.map(|_| Duration::from_millis(sent.duration_ms)),
            size: sent
                .status
                .map(|_| usize::try_from(sent.size).unwrap_or(usize::MAX)),
        })
    }

    fn collection_name(&self) -> SharedString {
        self.setup
            .opened
            .as_ref()
            .map_or_else(SharedString::default, |o| o.collection.name.clone().into())
    }

    /// The name of the item at `path`, as the tree shows it.
    fn name_of(&self, path: &Path) -> SharedString {
        let node = self
            .setup
            .opened
            .as_ref()
            .and_then(|o| o.collection.find(path));
        match node {
            Some(Node::Folder(folder)) => folder.name.clone().into(),
            Some(Node::Request(entry)) => entry.request.name.clone().into(),
            None => match self
                .setup
                .opened
                .as_ref()
                .and_then(|o| crate::examples::find(&o.collection, path))
            {
                Some(example) => example.name.clone().into(),
                None => path
                    .file_stem()
                    .map_or_default(|s| s.to_string_lossy().into_owned())
                    .into(),
            },
        }
    }

    fn heading(&self, area: Area) -> SharedString {
        match area {
            Area::Target => match &self.setup.target {
                Some(
                    Target::Request(path)
                    | Target::Folder(path)
                    | Target::Example(path)
                    | Target::Broken(path),
                ) => self.name_of(path),
                Some(Target::Several(paths)) => format!("{} requests", paths.len()).into(),
                None => SharedString::default(),
            },
            Area::Tab => self.setup.tab.clone(),
            Area::Collection => self.collection_name(),
            Area::App => "Butter".into(),
        }
    }
}

/// The language a "Copy as" command writes.
pub fn copy_language(id: &str) -> Option<Language> {
    match id {
        "copyAsCurl" => Some(Language::Curl),
        "copyAsHttpie" => Some(Language::Httpie),
        "copyAsFetch" => Some(Language::Fetch),
        "copyAsPython" => Some(Language::Python),
        _ => None,
    }
}

/// The height of the list and the preview: what the window has room for.
fn body_height(window: &Window) -> f32 {
    let room = f32::from(window.viewport_size().height) - FIELD_HEIGHT - STRIP_HEIGHT - 48.0;
    room.clamp(3.0 * ROW_HEIGHT, LIST_HEIGHT)
}

/// `text` with the matched parts in the accent color.
fn marked(text: &SharedString, marks: &[Range<usize>], cx: &App) -> StyledText {
    let style = HighlightStyle {
        color: Some(theme::colors(cx).accent_text),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..HighlightStyle::default()
    };
    StyledText::new(text.clone()).with_highlights(marks.iter().map(|range| (range.clone(), style)))
}

/// `url` with its variables in their color.
fn url_text(url: &str, cx: &App) -> StyledText {
    let style = HighlightStyle {
        color: Some(theme::colors(cx).variable),
        ..HighlightStyle::default()
    };
    let mut variables = Vec::new();
    let mut from = 0;
    while let Some(start) = url[from..].find("{{").map(|at| from + at) {
        let Some(end) = url[start..].find("}}").map(|at| start + at + 2) else {
            break;
        };
        variables.push((start..end, style));
        from = end;
    }
    StyledText::new(url.to_owned()).with_highlights(variables)
}

// Drawing.
impl Palette {
    fn render_field(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let environment = self.setup.opened.as_ref().and_then(|opened| {
            let session = opened.session.read(cx);
            if opened.collection.environments.is_empty() {
                return None;
            }
            let name: SharedString = session
                .environment()
                .map_or_else(|| "No environment".into(), |name| name.to_owned().into());
            Some((name, session.environment_color()))
        });
        h_flex()
            .h(px(FIELD_HEIGHT))
            .flex_none()
            .pl_4()
            .pr_4()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                // Names the dialog for screen readers: it has no title.
                div()
                    .id("palette-title")
                    .role(Role::Heading)
                    .aria_label("Command palette")
                    .flex_none()
                    .child(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(16.0))
                            .text_color(colors.text_secondary),
                    ),
            )
            .child(
                div().flex_1().min_w_0().child(
                    // Escape closes the palette, whatever is typed.
                    ui::input(&self.input)
                        .plain()
                        .restore_on_escape(false)
                        .text_size(px(15.0)),
                ),
            )
            .when_some(environment, |d, (name, color)| {
                d.child(
                    h_flex()
                        .id("palette-environment")
                        .role(Role::Label)
                        .aria_label(format!("Environment: {name}"))
                        .flex_none()
                        .max_w(px(200.0))
                        .gap(px(7.0))
                        .text_size(px(12.0))
                        .text_color(colors.text_secondary)
                        .child(env_color::marker(color, cx).size(px(12.0)).flex_none())
                        .child(div().min_w_0().truncate().child(name)),
                )
            })
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range.map(|ix| self.render_row(ix, cx)).collect()
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let heading = |text: SharedString| {
            div()
                .h(px(ROW_HEIGHT))
                .px(px(10.0))
                .pt(px(11.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors.text_secondary)
                .truncate()
                .child(text)
                .into_any_element()
        };
        let (label, description, content) = match self.rows[ix] {
            Row::Recent => return heading("Recent".into()),
            Row::Heading(area) => return heading(self.heading(area)),
            Row::Request(request) => self.request_row(&self.requests[request], cx),
            Row::Offer(offer) => self.offer_row(&self.setup.offers[offer], cx),
            Row::New => {
                let label: SharedString = format!("New request “{}”", self.typed(cx)).into();
                let content = command_content(
                    "icons/plus.svg",
                    div().min_w_0().truncate().child(label.clone()),
                    cx,
                );
                (label, SharedString::default(), content.into_any_element())
            }
        };
        let selected = ix == self.selected;
        div()
            .id(("palette-row", ix))
            .debug_selector(|| format!("palette-row-{ix}"))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .aria_description(description)
            .aria_selected(selected)
            .when(
                selected,
                gpui::StatefulInteractiveElement::aria_active_descendant,
            )
            .cursor_pointer()
            .h(px(ROW_HEIGHT))
            .relative()
            .rounded(px(4.0))
            .overflow_hidden()
            .when(selected, |d| {
                d.bg(colors.selected).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(px(2.0))
                        .bg(colors.accent_text),
                )
            })
            .when(!selected, |d| d.hover(|s| s.bg(theme.secondary_hover)))
            .child(content)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.select(ix, cx);
                this.choose(cx);
            }))
            .into_any_element()
    }

    /// The badge, name, folder and URL of a request, and what a screen
    /// reader says for them.
    fn request_row(&self, entry: &Entry, cx: &App) -> (SharedString, SharedString, AnyElement) {
        let colors = theme::colors(cx);
        let marks = self.marks(&entry.name, entry.details());
        let method = entry.method.map_or("—", method_label);
        let content = h_flex()
            .size_full()
            .px(px(10.0))
            .gap(px(10.0))
            .child(ui::method_badge(entry.method, method, cx).w(px(ui::BADGE_COLUMN_WIDTH)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(marked(&entry.name, &marks.name, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.text_secondary)
                    .child(marked(&entry.folder, &marks.folder, cx)),
            )
            .child(
                div()
                    .max_w(gpui::relative(0.45))
                    .min_w_0()
                    .truncate()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(marked(&entry.url, &marks.url, cx)),
            );
        (
            format!("{method} {}", entry.name).into(),
            [entry.folder.as_ref(), entry.url.as_ref()]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
                .into(),
            content.into_any_element(),
        )
    }

    fn offer_row(&self, offer: &Offer, cx: &App) -> (SharedString, SharedString, AnyElement) {
        let colors = theme::colors(cx);
        let marks = self.marks(&offer.label, Details::default());
        let key = keymap::shown_key(offer.command, cx);
        // Under its heading a command needn't say what it is about.
        let about = match offer.area {
            Area::Target | Area::Tab if !self.words.is_empty() => self.heading(offer.area),
            _ => SharedString::default(),
        };
        let state = offer.on.map(|on| if on { "On" } else { "Off" });
        let danger = offer.command.id == "deleteItem";
        let content = command_content(
            offer.icon,
            div()
                .min_w_0()
                .truncate()
                .when(danger, |d| d.text_color(cx.theme().danger))
                .child(marked(&offer.label, &marks.name, cx)),
            cx,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(colors.text_secondary)
                .child(about.clone()),
        )
        .when_some(state, |d, state| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(state),
            )
        })
        .when_some(key.clone(), |d, key| d.child(Kbd::new(key).flex_none()));
        let description: Vec<String> = [
            Some(about.to_string()).filter(|a| !a.is_empty()),
            state.map(str::to_owned),
            key.map(|key| Kbd::format(&key)),
        ]
        .into_iter()
        .flatten()
        .collect();
        (
            offer.label.clone(),
            description.join(", ").into(),
            content.into_any_element(),
        )
    }

    fn marks(&self, name: &str, details: Details) -> Marks {
        if self.words.is_empty() {
            Marks::default()
        } else {
            search::marks(name, details, &self.words)
        }
    }

    // ----- The preview -----

    fn render_preview(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let content = match self.selected_row() {
            Some(Row::Request(ix)) => self.request_preview(&self.requests[ix].path, cx),
            Some(Row::Offer(ix)) => self.offer_preview(&self.setup.offers[ix], cx),
            Some(Row::New) => {
                let folder = self.setup.opened.as_ref().map_or_default(|o| {
                    let probe = o.new_in.join("request");
                    folder_names(o.collection.folders_of(&probe))
                });
                let place = if folder.is_empty() {
                    ("Collection", self.collection_name().into_any_element())
                } else {
                    ("Folder", folder.into_any_element())
                };
                v_flex()
                    .child(title(self.typed(cx)))
                    .child(facts(vec![place], cx))
                    .into_any_element()
            }
            _ => div().into_any_element(),
        };
        div()
            .id("palette-preview")
            .role(Role::Group)
            .aria_label("Preview")
            .w(px(PREVIEW_WIDTH))
            .h_full()
            .flex_none()
            .p(px(18.0))
            .overflow_y_scroll()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.popover.blend(theme.background.opacity(0.45)))
            .child(content)
    }

    fn request_preview(&self, path: &Path, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let Some(request) = self.request(path, cx) else {
            return title(self.name_of(path)).into_any_element();
        };
        let folder = self
            .setup
            .opened
            .as_ref()
            .map_or_default(|o| folder_names(o.collection.folders_of(path)));
        let mut rows: Vec<(&'static str, AnyElement)> = Vec::new();
        if !folder.is_empty() {
            rows.push(("Folder", folder.into_any_element()));
        }
        if let Some(last) = self.last_send(path, cx) {
            let color = last
                .status
                .map_or(theme.danger, |status| status_color(status, cx));
            rows.push(("Last sent", last.when.into_any_element()));
            rows.push((
                "Result",
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(last.result)
                    .into_any_element(),
            ));
            if let Some(time) = last.time {
                rows.push(("Time", format_duration(time).into_any_element()));
            }
            if let Some(size) = last.size {
                rows.push(("Size", format_size(size).into_any_element()));
            }
        }
        let docs = request.docs.as_deref().and_then(docs_start);
        v_flex()
            .child(title(request.name.clone()))
            .child(
                h_flex()
                    .items_start()
                    .gap(px(9.0))
                    .child(ui::method_badge(
                        request.method,
                        request.method.map_or("—", method_label),
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .child(url_text(&request.url, cx)),
                    ),
            )
            .when(!rows.is_empty(), |d| d.child(facts(rows, cx).mt(px(16.0))))
            .when_some(docs, |d, docs| {
                d.child(
                    div()
                        .mt(px(18.0))
                        .pt(px(16.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .text_color(colors.text_secondary)
                        .line_clamp(DOCS_LINES)
                        .child(docs),
                )
            })
            .into_any_element()
    }

    fn offer_preview(&self, offer: &Offer, cx: &App) -> AnyElement {
        if copy_language(offer.command.id).is_some() {
            return self.code_preview(offer, cx);
        }
        let Some(opened) = &self.setup.opened else {
            return title(offer.label.clone()).into_any_element();
        };
        if matches!(
            offer.command.id,
            "chooseEnvironment" | "editEnvironments" | "compareEnvironments"
        ) {
            return Self::environments_preview(offer, opened, cx);
        }
        match (offer.area, &self.setup.target) {
            (Area::Target, Some(Target::Request(path))) => self.request_preview(path, cx),
            (Area::Target, Some(Target::Folder(path))) => {
                let inside = opened
                    .collection
                    .requests()
                    .iter()
                    .filter(|(_, r)| r.path.starts_with(path))
                    .count();
                let contents = crate::workspace::plural(inside, "request", "requests");
                v_flex()
                    .child(title(self.name_of(path)))
                    .child(facts(vec![("Contents", contents.into_any_element())], cx))
                    .into_any_element()
            }
            (Area::Target, Some(Target::Example(path))) => {
                let status = crate::examples::find(&opened.collection, path)
                    .and_then(|example| example.status);
                let request = path
                    .parent()
                    .map_or_default(|request| self.name_of(request));
                v_flex()
                    .child(title(self.name_of(path)))
                    .child(facts(
                        vec![
                            (
                                "Status",
                                gpui_component::h_flex()
                                    .child(crate::ui::status_badge(status, cx))
                                    .into_any_element(),
                            ),
                            ("Request", request.into_any_element()),
                        ],
                        cx,
                    ))
                    .into_any_element()
            }
            (Area::Target, Some(Target::Several(paths))) => v_flex()
                .child(title(self.heading(Area::Target)))
                .gap_1()
                .children(paths.iter().map(|path| {
                    div()
                        .text_color(theme::colors(cx).text_secondary)
                        .truncate()
                        .child(self.name_of(path))
                }))
                .into_any_element(),
            (Area::Collection, _) => {
                let collection = &opened.collection;
                v_flex()
                    .child(title(self.collection_name()))
                    .child(facts(
                        vec![
                            (
                                "Contents",
                                crate::workspace::plural(
                                    self.requests.len(),
                                    "request",
                                    "requests",
                                )
                                .into_any_element(),
                            ),
                            ("Format", format_name(collection.format).into_any_element()),
                            (
                                "Location",
                                crate::paths::display_path(&collection.root).into_any_element(),
                            ),
                        ],
                        cx,
                    ))
                    .into_any_element()
            }
            _ => title(offer.label.clone()).into_any_element(),
        }
    }

    fn environments_preview(offer: &Offer, opened: &Opened, cx: &App) -> AnyElement {
        let session = opened.session.read(cx);
        let chosen = session.environment();
        let rows = opened.collection.environments.iter().map(|environment| {
            let current = chosen == Some(environment.name.as_str());
            h_flex()
                .gap_2()
                .child(
                    env_color::marker(env_color::of(environment), cx)
                        .size(px(12.0))
                        .flex_none(),
                )
                .child(div().min_w_0().truncate().child(environment.name.clone()))
                .when(current, |d| {
                    d.child(
                        div()
                            .text_color(theme::colors(cx).text_secondary)
                            .child("Current"),
                    )
                })
        });
        v_flex()
            .child(title(offer.label.clone()))
            .child(v_flex().gap(px(7.0)).children(rows))
            .into_any_element()
    }

    fn code_preview(&self, offer: &Offer, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let code = self.code.clone().map(|code| match code {
            Ok(code) => div()
                .font_family(theme.mono_font_family.clone())
                .text_size(px(12.0))
                .line_height(px(20.0))
                .child(code),
            Err(message) => div().text_color(theme.danger).child(message),
        });
        v_flex()
            .child(title(offer.label.clone()))
            .children(code)
            .into_any_element()
    }

    // ----- The buttons -----

    fn render_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let fill = if theme.mode.is_dark() {
            theme.background
        } else {
            theme::colors(cx).field
        };
        let strip = h_flex()
            .h(px(STRIP_HEIGHT))
            .flex_none()
            .px_3()
            .justify_end()
            .gap_2()
            .bg(fill)
            .border_t_1()
            .border_color(theme.border)
            .rounded_b(ui::dialog::INNER_RADIUS);
        let (label, danger) = match self.selected_row() {
            Some(Row::Request(ix)) => {
                let path = self.requests[ix].path.clone();
                let send = keymap::command("sendRequest").and_then(|c| keymap::shown_key(c, cx));
                return strip
                    .child(
                        ui::button("palette-copy")
                            .debug_selector(|| "palette-copy".to_owned())
                            .label("Copy as cURL")
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(PaletteEvent::CopyAsCurl(path.clone()));
                            })),
                    )
                    .child(
                        ui::button("palette-send")
                            .debug_selector(|| "palette-send".to_owned())
                            .label("Send")
                            .children(send.map(Kbd::new))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send(cx))),
                    )
                    .child(Self::main_button("Open".into(), false, cx));
            }
            Some(Row::Offer(ix)) => {
                let offer = &self.setup.offers[ix];
                (offer.label.clone(), offer.command.id == "deleteItem")
            }
            Some(Row::New) => ("Create request".into(), false),
            _ => return strip,
        };
        strip.child(Self::main_button(label, danger, cx))
    }

    /// The button for what Enter does.
    fn main_button(label: SharedString, danger: bool, cx: &mut Context<Self>) -> ui::Button {
        let theme = cx.theme();
        let text = if danger {
            theme.danger
        } else {
            theme.primary_foreground
        };
        let button = ui::button("palette-main")
            .debug_selector(|| "palette-main".to_owned())
            .label(label)
            .child(Kbd::label("Enter").text_color(text).bg(text.opacity(0.14)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.choose(cx)));
        if danger {
            button.danger()
        } else {
            button.primary()
        }
    }
}

/// A command's row: its icon where requests have their badge, then `label`.
fn command_content(icon: &'static str, label: gpui::Div, cx: &App) -> gpui::Div {
    let color: Hsla = cx.theme().muted_foreground;
    h_flex()
        .size_full()
        .px(px(10.0))
        .gap(px(10.0))
        .child(
            h_flex()
                .w(px(ui::BADGE_COLUMN_WIDTH))
                .flex_none()
                .justify_center()
                .child(Icon::empty().path(icon).size(px(15.0)).text_color(color)),
        )
        .child(label)
}

/// What the preview is of.
fn title(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .mb(px(10.0))
        .text_size(px(15.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// Labels with their values, in two columns.
fn facts(rows: Vec<(&'static str, AnyElement)>, cx: &App) -> gpui::Div {
    let color = theme::colors(cx).text_secondary;
    v_flex()
        .mt_2()
        .gap(px(7.0))
        .children(rows.into_iter().map(|(label, value)| {
            h_flex()
                .items_start()
                .gap_3()
                .child(div().w(px(64.0)).flex_none().text_color(color).child(label))
                .child(div().flex_1().min_w_0().child(value))
        }))
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = f32::from(window.viewport_size().width) >= PREVIEW_FROM;
        let empty = self.rows.is_empty();
        let list = div()
            .id("palette-list")
            .role(Role::ListBox)
            .aria_label("Results")
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(LIST_PADDING))
            .when(empty, |d| {
                d.child(
                    div()
                        .p(px(16.0))
                        .text_center()
                        .text_color(theme::colors(cx).text_secondary)
                        .child("No matches"),
                )
            })
            .when(!empty, |d| {
                d.child(
                    uniform_list(
                        "palette-rows",
                        self.rows.len(),
                        cx.processor(Self::render_rows),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                )
            });
        v_flex()
            .id("palette")
            .key_context(PALETTE)
            .role(Role::Group)
            .aria_label("Command palette")
            .w_full()
            .rounded(ui::dialog::INNER_RADIUS)
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                this.step(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                this.step(1, cx);
            }))
            .capture_action(cx.listener(|this, _: &MovePageUp, window, cx| {
                cx.stop_propagation();
                this.step(-Self::page(window), cx);
            }))
            .capture_action(cx.listener(|this, _: &MovePageDown, window, cx| {
                cx.stop_propagation();
                this.step(Self::page(window), cx);
            }))
            .on_action(cx.listener(|this, _: &SendRequest, _, cx| this.send(cx)))
            // Pressed again, the shortcut closes what it opened.
            .on_action(|_: &OpenPalette, window, cx| {
                gpui_component::WindowExt::close_dialog(window, cx);
            })
            .child(self.render_field(cx))
            .child(
                h_flex()
                    .items_start()
                    .h(px(body_height(window)))
                    .child(list)
                    .when(wide, |d| d.child(self.render_preview(cx))),
            )
            .child(self.render_actions(cx))
    }
}

#[cfg(test)]
impl Palette {
    /// The rows as text, headings with a `#`, and the selected one with a
    /// `>`.
    pub fn row_texts(&self, cx: &App) -> Vec<String> {
        let texts = self.rows.iter().enumerate().map(|(ix, row)| {
            let text = match row {
                Row::Recent => "# Recent".to_owned(),
                Row::Heading(area) => format!("# {}", self.heading(*area)),
                Row::Request(ix) => self.requests[*ix].name.to_string(),
                Row::Offer(ix) => self.setup.offers[*ix].label.to_string(),
                Row::New => format!("New request “{}”", self.typed(cx)),
            };
            if ix == self.selected {
                format!("> {text}")
            } else {
                text
            }
        });
        texts.collect()
    }

    pub fn code(&self) -> Option<Result<SharedString, SharedString>> {
        self.code.clone()
    }

    pub fn last_result(&self, path: &Path, cx: &App) -> Option<String> {
        self.last_send(path, cx).map(|last| last.result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_shortened_to_what_tells_them_apart() {
        assert_eq!(short_url("{{baseUrl}}/orders"), "/orders");
        assert_eq!(short_url("{{url}}"), "{{url}}");
        assert_eq!(short_url("https://a.test/x"), "https://a.test/x");
    }

    #[test]
    fn the_docs_start_with_their_first_paragraph() {
        assert_eq!(
            docs_start("# Orders\n\nReturns `one` order\nwith its items.\n\nMore."),
            Some("Returns one order with its items.".to_owned())
        );
        assert_eq!(docs_start("# Only a title\n"), None);
    }
}
