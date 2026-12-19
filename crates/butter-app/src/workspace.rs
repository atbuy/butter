//! The main window's contents: the start screen, or an open collection.

use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, Node};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, FocusHandle, Focusable, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};

use crate::actions::{self, CycleAppearance, OpenCollection, ToggleSidebar};
use crate::paths::display_path;
use crate::recent::Recent;
use crate::settings::{Appearance, Settings};
use crate::theme::{self, Colors};

const HEADER_HEIGHT: f32 = 46.0;
const STATUS_HEIGHT: f32 = 28.0;
const SIDEBAR_WIDTH: f32 = 260.0;
const TREE_INDENT: f32 = 14.0;

/// What the window shows.
enum Screen {
    Start,
    /// A collection is being read; the start screen stays up meanwhile.
    Opening(PathBuf),
    Collection(Box<Collection>),
}

pub struct Workspace {
    screen: Screen,
    settings: Settings,
    recent: Recent,
    sidebar_open: bool,
    /// A problem to show until dismissed, such as a collection that failed
    /// to open.
    notice: Option<SharedString>,
    /// Counts opens, so a slow open that finishes after a newer one is ignored.
    open_generation: u64,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(
        settings: Settings,
        notice: Option<String>,
        open: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        theme::apply(settings.appearance, window, cx);
        let follow_desktop = cx.observe_window_appearance(window, |this, window, cx| {
            if this.settings.appearance == Appearance::System {
                theme::apply(Appearance::System, window, cx);
            }
        });
        let mut this = Self {
            screen: Screen::Start,
            settings,
            recent: Recent::load(),
            sidebar_open: true,
            notice: notice.map(Into::into),
            open_generation: 0,
            focus,
            _subscriptions: vec![follow_desktop],
        };
        if let Some(path) = open {
            this.open(path, window, cx);
        }
        this
    }

    /// Opens the collection holding `path` (the collection folder itself, a
    /// folder inside it, or one of its files), reading it off the UI thread.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_generation += 1;
        let generation = self.open_generation;
        self.notice = None;
        self.screen = Screen::Opening(path.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { read_collection(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.open_generation == generation {
                    this.opened(result, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn opened(
        &mut self,
        result: Result<Collection, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(collection) => {
                self.recent.add(&collection.root, &collection.name);
                if let Err(err) = self.recent.save() {
                    log::warn!("can't save the recent collections: {err}");
                }
                window.set_window_title(&format!("{} — Butter", collection.name));
                self.screen = Screen::Collection(Box::new(collection));
            }
            Err(message) => {
                self.screen = Screen::Start;
                self.notice = Some(message.into());
            }
        }
        cx.notify();
    }

    #[allow(
        clippy::unused_self,
        reason = "action handlers are methods of the view"
    )]
    fn on_open(&mut self, _: &OpenCollection, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match picked.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                // Cancelled, or the picker went away.
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.notice =
                            Some(format!("Couldn't show the folder picker: {err}").into());
                        cx.notify();
                    })
                    .ok();
                    None
                }
            };
            if let Some(path) = picked {
                this.update_in(cx, |this, window, cx| this.open(path, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    fn on_cycle_appearance(
        &mut self,
        _: &CycleAppearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.appearance = self.settings.appearance.next();
        theme::apply(self.settings.appearance, window, cx);
        if let Err(err) = self.settings.save() {
            self.notice = Some(format!("Couldn't save the settings: {err}").into());
        }
        cx.notify();
    }

    fn appearance_button(&self) -> Button {
        let appearance = self.settings.appearance;
        let icon = match appearance {
            Appearance::System => Icon::empty().path("icons/sun-moon.svg"),
            Appearance::Light => Icon::new(IconName::Sun),
            Appearance::Dark => Icon::new(IconName::Moon),
        };
        let tip = format!("Appearance: {}", appearance.label());
        Button::new("appearance")
            .ghost()
            .icon(icon)
            .tooltip(tip)
            .on_click(|_: &ClickEvent, window, cx| {
                window.dispatch_action(Box::new(CycleAppearance), cx);
            })
    }

    fn render_notice(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let message = self.notice.clone()?;
        let theme = cx.theme();
        Some(
            h_flex()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .bg(theme.red_light)
                .text_color(theme.foreground)
                .child(Icon::new(IconName::TriangleAlert).text_color(theme.danger))
                .child(div().flex_1().min_w_0().child(message))
                .child(
                    Button::new("dismiss-notice")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Dismiss")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_start(&self, cx: &Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let opening = match &self.screen {
            Screen::Opening(path) => Some(display_path(path)),
            _ => None,
        };
        let recent = self.recent.collections().to_vec();

        v_flex()
            .id("start")
            .size_full()
            .items_center()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w(px(440.0))
                    .max_w_full()
                    .px_4()
                    .pt(px(96.0))
                    .pb_8()
                    .gap_6()
                    .child(
                        h_flex()
                            .gap_3()
                            .child(img("logo.svg").size(px(44.0)))
                            .child(div().text_size(px(24.0)).font_semibold().child("Butter")),
                    )
                    .child(
                        h_flex().gap_3().child(
                            Button::new("open")
                                .primary()
                                .label("Open collection…")
                                .icon(IconName::FolderOpen)
                                .disabled(opening.is_some())
                                .loading(opening.is_some())
                                .tooltip_with_action(
                                    "Open collection",
                                    &OpenCollection,
                                    Some(actions::WORKSPACE),
                                )
                                .on_click(|_: &ClickEvent, window, cx| {
                                    window.dispatch_action(Box::new(OpenCollection), cx);
                                }),
                        ),
                    )
                    .when_some(opening, |this, path| {
                        this.child(
                            div()
                                .text_color(colors.text_secondary)
                                .child(format!("Opening {path}…")),
                        )
                    })
                    .children(self.render_notice(cx))
                    .when(!recent.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .px_2()
                                        .pb_1()
                                        .text_size(px(12.0))
                                        .font_medium()
                                        .text_color(colors.text_secondary)
                                        .child("Recent"),
                                )
                                .children(recent.into_iter().enumerate().map(|(i, entry)| {
                                    Self::render_recent(i, &entry.path, &entry.name, cx)
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_recent(index: usize, path: &Path, name: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let missing = !path.exists();
        let open_path = path.to_owned();
        let remove_path = path.to_owned();
        h_flex()
            .id(("recent", index))
            .group("recent-row")
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(theme.radius)
            .cursor_pointer()
            .hover(|style| style.bg(colors.raised))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open(open_path.clone(), window, cx);
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_medium()
                            .truncate()
                            .when(missing, |this| this.text_color(colors.text_secondary))
                            .child(name.to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(colors.text_secondary)
                            .truncate()
                            .child(if missing {
                                format!("{} (not found)", display_path(path))
                            } else {
                                display_path(path)
                            }),
                    ),
            )
            .child(
                div()
                    .invisible()
                    .group_hover("recent-row", gpui::Styled::visible)
                    .child(
                        Button::new(("remove-recent", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Remove from list")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.recent.remove(&remove_path);
                                if let Err(err) = this.recent.save() {
                                    log::warn!("can't save the recent collections: {err}");
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_collection(&self, collection: &Collection, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let header = h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .px(px(14.0))
            .gap(px(10.0))
            .bg(colors.panel)
            .border_b_1()
            .border_color(theme.border)
            .child(img("logo.svg").size(px(22.0)))
            .child(
                div()
                    .font_semibold()
                    .truncate()
                    .child(collection.name.clone()),
            )
            .child(div().flex_1())
            .child(
                Button::new("open")
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .tooltip_with_action(
                        "Open collection",
                        &OpenCollection,
                        Some(actions::WORKSPACE),
                    )
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(OpenCollection), cx);
                    }),
            )
            .child(self.appearance_button());

        let main = v_flex()
            .flex_1()
            .min_w_0()
            .p_3()
            .gap_3()
            .children(self.render_notice(cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img("logo.svg").size(px(96.0)).opacity(0.12)),
            );

        let requests = collection.requests().len();
        let status = h_flex()
            .h(px(STATUS_HEIGHT))
            .flex_none()
            .px_2()
            .gap_2()
            .text_size(px(11.5))
            .text_color(colors.text_secondary)
            .bg(colors.panel)
            .border_t_1()
            .border_color(theme.border)
            .child(div().truncate().child(display_path(&collection.root)))
            .child("·")
            .child(plural(requests, "request", "requests"))
            .child("·")
            .child(plural(
                collection.environments.len(),
                "environment",
                "environments",
            ));

        v_flex()
            .size_full()
            .child(header)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .when(self.sidebar_open, |this| {
                        this.child(render_sidebar(collection, cx))
                    })
                    .child(main),
            )
            .child(status)
            .into_any_element()
    }
}

/// The collection tree. A plain list for now; the sidebar proper (selection,
/// menus, drag and drop, only visible rows drawn) replaces it.
fn render_sidebar(collection: &Collection, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    let mut rows = Vec::new();
    tree_rows(
        &collection.items,
        0,
        colors,
        theme.muted_foreground,
        &mut rows,
    );
    let problems = collection.problems.len();
    v_flex()
        .w(px(SIDEBAR_WIDTH))
        .flex_none()
        .bg(colors.panel)
        .border_r_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .id("tree")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py_2()
                .px_2()
                .children(rows),
        )
        .when(problems > 0, |this| {
            let message = collection
                .problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            this.child(
                h_flex()
                    .id("problems")
                    .flex_none()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(px(12.0))
                    .text_color(colors.status_client_error)
                    .child(Icon::new(IconName::TriangleAlert).small())
                    .child(plural(
                        problems,
                        "file with problems",
                        "files with problems",
                    ))
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(message.clone()).build(window, cx)
                    }),
            )
        })
        .into_any_element()
}

fn tree_rows(
    items: &[Node],
    depth: usize,
    colors: &Colors,
    muted: Hsla,
    out: &mut Vec<AnyElement>,
) {
    #[allow(clippy::cast_precision_loss)]
    let indent = px(8.0 + depth as f32 * TREE_INDENT);
    for item in items {
        match item {
            Node::Folder(folder) => {
                out.push(
                    h_flex()
                        .h(px(28.0))
                        .pl(indent)
                        .pr_2()
                        .gap_2()
                        .child(Icon::new(IconName::Folder).small().text_color(muted))
                        .child(div().truncate().child(folder.name.clone()))
                        .into_any_element(),
                );
                tree_rows(&folder.items, depth + 1, colors, muted, out);
            }
            Node::Request(entry) => {
                let method = entry.request.method;
                out.push(
                    h_flex()
                        .h(px(28.0))
                        .pl(indent)
                        .pr_2()
                        .gap_2()
                        .child(
                            div()
                                .w(px(44.0))
                                .flex_none()
                                .text_size(px(10.5))
                                .font_bold()
                                .font_family("JetBrains Mono")
                                .text_color(
                                    method.map_or(colors.method_other, |m| colors.method(m)),
                                )
                                .child(method.map_or("—", |m| m.as_str())),
                        )
                        .child(div().truncate().child(entry.request.name.clone()))
                        .into_any_element(),
                );
            }
        }
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Reads the collection holding `path`, for display: errors are sentences.
fn read_collection(path: &Path) -> Result<Collection, String> {
    if !path.exists() {
        return Err(format!("{} doesn't exist.", display_path(path)));
    }
    let Some(root) = Collection::find_root(path) else {
        return Err(format!(
            "{} isn't a collection: no collection file in it or the folders above it.",
            display_path(path)
        ));
    };
    Collection::open(&root).map_err(|err| format!("Couldn't open the collection: {err}"))
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let content = match &self.screen {
            Screen::Collection(collection) => self.render_collection(collection, cx),
            Screen::Start | Screen::Opening(_) => v_flex()
                .size_full()
                .child(
                    h_flex()
                        .flex_none()
                        .justify_end()
                        .p_2()
                        .child(self.appearance_button()),
                )
                .child(div().flex_1().min_h_0().child(self.render_start(cx)))
                .into_any_element(),
        };
        div()
            .key_context(actions::WORKSPACE)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_cycle_appearance))
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(theme.font_size)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections")
            .join(name)
    }

    #[test]
    fn opens_from_the_root_a_subfolder_or_a_file() {
        for path in [
            fixture("shop-butter"),
            fixture("shop-butter/orders/fulfilment"),
            fixture("shop-butter/orders/list-orders.butter"),
            fixture("shop"),
        ] {
            let collection = read_collection(&path).unwrap();
            assert!(!collection.requests().is_empty(), "{}", path.display());
        }
    }

    #[test]
    fn missing_and_non_collection_folders_are_explained() {
        let err = read_collection(Path::new("/no/such/folder")).unwrap_err();
        assert!(err.ends_with("doesn't exist."), "{err}");
        let dir = tempfile::tempdir().unwrap();
        let err = read_collection(dir.path()).unwrap_err();
        assert!(err.contains("isn't a collection"), "{err}");
    }

    #[test]
    fn counts_read_naturally() {
        assert_eq!(plural(1, "request", "requests"), "1 request");
        assert_eq!(plural(0, "request", "requests"), "0 requests");
        assert_eq!(plural(7, "request", "requests"), "7 requests");
    }
}
