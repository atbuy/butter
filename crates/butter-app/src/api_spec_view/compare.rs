//! The API specs of two environments beside each other: what differs, and
//! what of it breaks those who call the first once it has the second's
//! version. It only reads the copies there are.

use butter_core::model::Method;
use butter_core::specification::Address;
use butter_core::specification::across::{Across, Apart, Part};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, ScrollHandle, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, UniformListScrollHandle, Window, div, px,
    relative, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::PopupMenuItem;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::{ActiveTheme as _, Icon, Side, StyledExt as _, h_flex, v_flex};

use super::source::{Place, Section, Source};
use super::{ApiSpecView, boxed, heading_row};
use crate::actions::{self, SelectFirst, SelectLast, SelectNext, SelectPrevious};
use crate::sidebar::{ROW_HEIGHT, method_label, sentence};
use crate::ui::{self, Inactive as _};
use crate::{env_color, theme};

/// Which two are compared, and what was found.
#[derive(Default)]
pub(super) struct Comparing {
    /// The environments picked; until then the ones that suggest themselves.
    picked: Option<[String; 2]>,
    found: Option<Found>,
    only_breaking: bool,
    /// The operation shown, once one was picked.
    shown: Option<(Which, String)>,
    reading: Option<Task<()>>,
    list: UniformListScrollHandle,
    detail: ScrollHandle,
}

enum Found {
    /// This environment has no copy yet.
    NotSynced(String),
    Failed(SharedString),
    Ready(Box<Across>),
}

/// The lists of a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Different,
    OnlyFrom,
    OnlyTo,
}

enum Row {
    Heading(SharedString),
    /// The operation at this place of one of the lists.
    Operation(Which, usize),
}

/// An operation as the list shows it.
struct Listed<'a> {
    operation: &'a str,
    title: &'a str,
    moved: bool,
    breaks: bool,
}

fn listed(across: &Across, which: Which, ix: usize) -> Option<Listed<'_>> {
    let single = match which {
        Which::Different => {
            let pair = across.different.get(ix)?;
            return Some(Listed {
                operation: &pair.operation,
                title: &pair.title,
                moved: pair.moved_from.is_some(),
                breaks: pair.breaks(),
            });
        }
        Which::OnlyFrom => across.only_from.get(ix)?,
        Which::OnlyTo => across.only_to.get(ix)?,
    };
    Some(Listed {
        operation: &single.operation,
        title: &single.title,
        moved: false,
        breaks: which == Which::OnlyFrom,
    })
}

fn split(operation: &str) -> (Option<Method>, &str) {
    let (method, path) = operation.split_once(' ').unwrap_or(("", operation));
    (method.parse().ok(), path)
}

/// `Staging 2.4`, or only its name.
fn called(place: &Place) -> String {
    let name = place.environment.clone().unwrap_or_default();
    match place.version.as_ref().filter(|v| !v.is_empty()) {
        Some(version) => format!("{name} {version}"),
        None => name,
    }
}

/// What a value is called and, smaller, where it is.
fn label_of(one: &Apart) -> (SharedString, Option<SharedString>) {
    let place: SharedString = match &one.place {
        Part::Operation => "Deprecated".into(),
        Part::Path => "Path".into(),
        Part::Auth => "Auth".into(),
        Part::Body => "Body".into(),
        Part::Parameter(place) => match place.as_str() {
            "path" => "Path".into(),
            "query" => "Query".into(),
            "header" => "Header".into(),
            "cookie" => "Cookie".into(),
            "form" => "Form".into(),
            other => other.to_owned().into(),
        },
        Part::Response(code) => format!("Response {code}").into(),
        Part::ResponseHeader(code) => format!("Response {code} header").into(),
    };
    if one.name.is_empty() {
        (place, None)
    } else {
        (one.name.clone().into(), Some(place))
    }
}

/// What one side says, and whether it says anything.
fn value_of(one: &Apart, value: Option<&String>) -> (SharedString, bool) {
    match value {
        _ if one.place == Part::Operation => {
            (if value.is_some() { "Yes" } else { "No" }.into(), true)
        }
        Some(value) => (value.clone().into(), true),
        None => ("Not there".into(), false),
    }
}

fn breaks_mark(cx: &App) -> gpui::Div {
    div()
        .flex_none()
        .text_size(px(11.5))
        .text_color(theme::colors(cx).status_client_error)
        .child("Breaks")
}

impl ApiSpecView {
    // ----- What is compared -----

    /// Whether there are specs to compare: each environment has its own.
    pub fn can_compare(&self) -> bool {
        self.source.as_ref().is_some_and(|source| {
            let address = source.address();
            address.is_some_and(Address::per_environment) && source.places.len() > 1
        })
    }

    fn place(&self, name: &str) -> Option<&Place> {
        let mut places = self.source.as_ref()?.places.iter();
        places.find(|p| p.environment.as_deref() == Some(name))
    }

    /// The two compared: those picked, while they are there, or another one
    /// and the one the requests follow.
    fn compared_names(&self) -> Option<[String; 2]> {
        if !self.can_compare() {
            return None;
        }
        if let Some(picked) = &self.comparing.picked
            && picked.iter().all(|name| self.place(name).is_some())
        {
            return Some(picked.clone());
        }
        let places = &self.source.as_ref()?.places;
        let to = places.iter().find(|p| p.follows).or(places.first())?;
        let others = || places.iter().filter(|p| p.environment != to.environment);
        let from = others()
            .find(|p| p.version.is_some())
            .or_else(|| others().next())?;
        Some([from.environment.clone()?, to.environment.clone()?])
    }

    /// Compares them again when that is what is shown, as one was picked or
    /// a copy may have changed.
    pub(super) fn compare_again(&mut self, cx: &mut Context<Self>) {
        if self.section != Section::Compare {
            return;
        }
        let Some(names) = self.compared_names() else {
            self.section = Section::Operations;
            self.comparing = Comparing::default();
            return;
        };
        let Some(address) = self.source.as_ref().and_then(Source::address).cloned() else {
            return;
        };
        self.comparing.reading = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let mut read = Vec::new();
                    for name in &names {
                        match address.read_copy(name) {
                            Ok(Some(specification)) => read.push(specification),
                            Ok(None) => return Found::NotSynced(name.clone()),
                            Err(why) => return Found::Failed(sentence(&why).into()),
                        }
                    }
                    Found::Ready(Box::new(Across::of(&read[0], &read[1])))
                })
                .await;
            this.update(cx, |this, cx| {
                this.comparing.found = Some(found);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Compares with `name` on this side. Picking the one on the other side
    /// swaps them.
    fn pick_compared(&mut self, side: usize, name: String, cx: &mut Context<Self>) {
        let Some(mut names) = self.compared_names() else {
            return;
        };
        if names[side] == name {
            return;
        }
        if names[1 - side] == name {
            names.swap(0, 1);
        } else {
            names[side] = name;
        }
        self.comparing.picked = Some(names);
        self.comparing.shown = None;
        // What was found was about the others.
        self.comparing.found = None;
        self.comparing.detail.set_offset(gpui::Point::default());
        self.compare_again(cx);
        cx.notify();
    }

    fn swap_compared(&mut self, cx: &mut Context<Self>) {
        if let Some([_, to]) = self.compared_names() {
            self.pick_compared(0, to, cx);
        }
    }

    // ----- The list -----

    fn across(&self) -> Option<&Across> {
        match self.comparing.found.as_ref()? {
            Found::Ready(across) => Some(across),
            _ => None,
        }
    }

    fn compare_rows(&self) -> Vec<Row> {
        let (Some(across), Some([from, to])) = (self.across(), self.compared_names()) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for (which, count, heading) in [
            (Which::Different, across.different.len(), "Different".into()),
            (
                Which::OnlyFrom,
                across.only_from.len(),
                format!("Only in {from}"),
            ),
            (Which::OnlyTo, across.only_to.len(), format!("Only in {to}")),
        ] {
            let kept: Vec<usize> = (0..count)
                .filter(|ix| {
                    !self.comparing.only_breaking
                        || listed(across, which, *ix).is_some_and(|one| one.breaks)
                })
                .collect();
            if !kept.is_empty() {
                rows.push(Row::Heading(heading.into()));
                rows.extend(kept.into_iter().map(|ix| Row::Operation(which, ix)));
            }
        }
        rows
    }

    /// The operation shown, by its row: the first until one is picked.
    fn compared_row(&self, rows: &[Row]) -> Option<usize> {
        let across = self.across()?;
        let picked = self.comparing.shown.as_ref().and_then(|(which, name)| {
            rows.iter().position(|row| match row {
                Row::Operation(at, ix) if at == which => {
                    listed(across, *at, *ix).is_some_and(|one| one.operation == name)
                }
                _ => false,
            })
        });
        picked.or_else(|| {
            rows.iter()
                .position(|row| matches!(row, Row::Operation(..)))
        })
    }

    fn show_compared(&mut self, which: Which, ix: usize, cx: &mut Context<Self>) {
        let one = self.across().and_then(|across| listed(across, which, ix));
        let shown = one.map(|one| (which, one.operation.to_owned()));
        if shown != self.comparing.shown {
            self.comparing.shown = shown;
            self.comparing.detail.set_offset(gpui::Point::default());
            cx.notify();
        }
    }

    /// Goes to another operation, picked from how many there are and which
    /// of them is shown.
    fn go_to_compared(
        &mut self,
        to: impl FnOnce(usize, usize) -> Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let rows = self.compare_rows();
        let places: Vec<(usize, Which, usize)> = rows
            .iter()
            .enumerate()
            .filter_map(|(row, kind)| match kind {
                Row::Operation(which, ix) => Some((row, *which, *ix)),
                Row::Heading(_) => None,
            })
            .collect();
        let shown = self.compared_row(&rows);
        let at = places.iter().position(|(row, ..)| Some(*row) == shown);
        let next = at.and_then(|at| to(places.len(), at));
        let Some((row, which, ix)) = next.and_then(|next| places.get(next).copied()) else {
            return;
        };
        self.show_compared(which, ix, cx);
        // Its heading comes into view with the first of a kind.
        let above = row.checked_sub(1);
        let top = above.filter(|above| matches!(rows[*above], Row::Heading(_)));
        self.comparing
            .list
            .scroll_to_item(top.unwrap_or(row), ScrollStrategy::Nearest);
    }

    // ----- Drawing -----

    pub(super) fn render_compare(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(names) = self.compared_names() else {
            return div().into_any_element();
        };
        let content = match &self.comparing.found {
            // It takes a moment at most.
            None => div().into_any_element(),
            Some(Found::NotSynced(name)) => self.render_not_synced(name, cx),
            Some(Found::Failed(why)) => self.render_failed(false, why, cx),
            Some(Found::Ready(across)) if across.count() == 0 => Self::render_same(cx),
            Some(Found::Ready(across)) => {
                let detail = self.render_compared(across, &names, cx);
                h_resizable("spec-compare-and-detail")
                    .child(
                        resizable_panel()
                            .size(px(372.0))
                            .size_range(px(300.0)..px(f32::MAX))
                            .child(self.render_compare_list(across, window, cx)),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(360.0)..px(f32::MAX))
                            .children(detail),
                    )
                    .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .child(self.render_compare_bar(&names, cx))
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn render_compare_bar(&self, names: &[String; 2], cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let filter = self
            .across()
            .filter(|across| across.count() > 0)
            .map(|across| {
                ui::segments(
                    "compare-filter",
                    "Which differences",
                    self.comparing.only_breaking,
                )
                .choice(false, "All")
                .count(across.count())
                .choice(true, "Breaks callers")
                .count(across.breaking())
                .on_pick(move |only, _, cx| {
                    this.update(cx, |this, cx| {
                        this.comparing.only_breaking = only;
                        cx.notify();
                    })
                    .ok();
                })
            });
        h_flex()
            .flex_none()
            .h(px(ui::HEADER_HEIGHT))
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(self.render_compared_choice(0, &names[0], cx))
            .child(
                ui::button("swap-compared")
                    .debug_selector(|| "swap-compared".to_owned())
                    .ghost()
                    .icon(Icon::empty().path("icons/arrow-left-right.svg"))
                    .tooltip("Swap")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.swap_compared(cx))),
            )
            .child(self.render_compared_choice(1, &names[1], cx))
            .child(div().flex_1())
            .children(filter)
    }

    fn render_compared_choice(
        &self,
        side: usize,
        name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let title = ["From", "To"][side];
        let places = self.source.as_ref().map_or(&[][..], |s| &s.places);
        let choices: Vec<(String, String, Icon)> = places
            .iter()
            .filter_map(|place| {
                let name = place.environment.clone()?;
                Some((name, called(place), env_color::marker(place.color, cx)))
            })
            .collect();
        let place = self.place(name);
        let shown = place.map_or_else(|| name.to_owned(), called);
        let color = place.and_then(|place| place.color);
        let chosen = name.to_owned();
        let this = cx.entity().downgrade();
        ui::button(("compared-spec", side))
            .debug_selector(move || format!("compared-spec-{side}"))
            .outline()
            .accessibility_label(format!("{title}: {shown}"))
            .icon(env_color::marker(color, cx))
            .label(shown)
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(
                    menu.accessibility_label(title).check_side(Side::Right),
                    |menu, (name, label, marker)| {
                        let (this, name) = (this.clone(), name.clone());
                        let item = PopupMenuItem::new(label.clone()).checked(name == chosen);
                        menu.item(item.icon(marker.clone()).on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.pick_compared(side, name.clone(), cx))
                                .ok();
                        }))
                    },
                )
            })
    }

    fn render_not_synced(&self, name: &str, cx: &mut Context<Self>) -> AnyElement {
        let environment = Some(name.to_owned());
        let busy = self.syncing.contains(&environment);
        let url = self.place(name).map(|place| place.url.clone());
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .max_w(px(560.0))
                    .text_center()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_semibold()
                            .child(format!("{name} isn’t synced yet")),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(theme::colors(cx).text_secondary)
                            .children(url),
                    ),
            )
            .child(
                ui::button("sync-compared")
                    .debug_selector(|| "sync-compared".to_owned())
                    .primary()
                    .icon(Icon::empty().path("icons/refresh-cw.svg"))
                    .label(format!("Sync {name}"))
                    .loading(busy)
                    .inactive(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.request_sync(environment.clone(), window, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_same(cx: &App) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                Icon::empty()
                    .path("icons/circle-check.svg")
                    .size(px(28.0))
                    .text_color(theme::colors(cx).status_success),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_semibold()
                    .text_center()
                    .child("Both describe the same API"),
            )
            .into_any_element()
    }

    fn render_compare_list(
        &self,
        across: &Across,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let count = self.compare_rows().len();
        let keyboard = theme::in_use(&self.compare_focus, window);
        let same = match across.same {
            _ if self.comparing.only_breaking => None,
            0 => None,
            1 => Some("1 operation is the same".to_owned()),
            count => Some(format!("{count} operations are the same")),
        };
        v_flex()
            .id("spec-compared")
            .key_context(actions::API_SPEC)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.go_to_compared(|_, at| at.checked_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.go_to_compared(|_, at| Some(at + 1), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.go_to_compared(|_, _| Some(0), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.go_to_compared(|count, _| count.checked_sub(1), cx);
            }))
            .track_focus(&self.compare_focus)
            .role(Role::List)
            .aria_label("Differences")
            .size_full()
            .pt_2()
            .when(count == 0, |d| {
                d.child(
                    div()
                        .px(px(14.0))
                        .py_2()
                        .text_color(secondary)
                        .child("No operations found"),
                )
            })
            .child(
                div().flex_1().min_h_0().child(
                    uniform_list(
                        "spec-compared-rows",
                        count,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let rows = this.compare_rows();
                            let shown = this.compared_row(&rows);
                            range
                                .filter_map(|ix| {
                                    Some(match rows.get(ix)? {
                                        Row::Heading(label) => heading_row(ix, label.clone(), cx),
                                        Row::Operation(which, at) => this.render_compared_row(
                                            ix,
                                            (*which, *at),
                                            (shown == Some(ix), keyboard),
                                            cx,
                                        )?,
                                    })
                                })
                                .map(|row| {
                                    h_flex()
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .px(px(6.0))
                                        .child(row)
                                        .into_any_element()
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.comparing.list)
                    .size_full(),
                ),
            )
            .children(same.map(|same| {
                div()
                    .flex_none()
                    .px(px(14.0))
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_size(px(12.0))
                    .text_color(secondary)
                    .child(same)
            }))
    }

    fn render_compared_row(
        &self,
        row: usize,
        (which, ix): (Which, usize),
        (selected, keyboard): (bool, bool),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let one = listed(self.across()?, which, ix)?;
        let (method, _) = split(one.operation);
        let tip: SharedString = one.operation.to_owned().into();
        let mut said = vec![one.operation];
        said.extend(one.moved.then_some("moved"));
        said.extend(one.breaks.then_some("breaks callers"));
        let element = Self::row(
            row,
            one.title.to_owned().into(),
            method,
            selected,
            keyboard,
            cx,
        )
        .aria_description(said.join(", "))
        .when(one.moved, |d| {
            d.child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(theme::colors(cx).text_secondary)
                    .child("Moved"),
            )
        })
        .when(one.breaks, |d| d.child(breaks_mark(cx)))
        .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            window.focus(&this.compare_focus, cx);
            this.show_compared(which, ix, cx);
        }));
        Some(element.into_any_element())
    }

    /// The operation shown, with each value that differs in both.
    fn render_compared(
        &self,
        across: &Across,
        names: &[String; 2],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rows = self.compare_rows();
        let Row::Operation(which, ix) = rows.get(self.compared_row(&rows)?)? else {
            return None;
        };
        let one = listed(across, *which, *ix)?;
        let (method, path) = split(one.operation);
        let heading = v_flex()
            .gap_2()
            .child(
                div()
                    .id("spec-compared-operation")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(one.title.to_owned())
                    .text_size(px(18.0))
                    .font_semibold()
                    .child(one.title.to_owned()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::method_badge(
                        method,
                        method.map_or("—", method_label),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(path.to_owned()),
                    ),
            );
        let content = match which {
            Which::Different => self
                .render_apart(&across.different[*ix].differences, names, cx)
                .into_any_element(),
            Which::OnlyFrom | Which::OnlyTo => {
                let name = &names[usize::from(*which == Which::OnlyTo)];
                let color = self.place(name).and_then(|place| place.color);
                h_flex()
                    .gap_2()
                    .child(env_color::marker(color, cx))
                    .child(format!("Only in {name}"))
                    .when(one.breaks, |d| d.child(breaks_mark(cx)))
                    .into_any_element()
            }
        };
        Some(
            v_flex()
                .id("spec-compared-detail")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.comparing.detail)
                .p_4()
                .gap_5()
                .child(heading)
                .child(content)
                .into_any_element(),
        )
    }

    fn render_apart(
        &self,
        differences: &[Apart],
        names: &[String; 2],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let border = cx.theme().border;
        let row = |cells: [AnyElement; 3], mark: Option<AnyElement>| {
            let [label, from, to] = cells;
            h_flex()
                .min_h(px(36.0))
                .items_start()
                .px_3()
                .py_2()
                .gap_3()
                .child(div().w(relative(0.28)).flex_none().min_w_0().child(label))
                .child(div().flex_1().min_w_0().child(from))
                .child(div().flex_1().min_w_0().child(to))
                .child(div().w(px(44.0)).flex_none().children(mark))
        };
        let side = |name: &str| {
            let color = self.place(name).and_then(|place| place.color);
            h_flex()
                .gap_2()
                .text_size(px(12.0))
                .font_medium()
                .text_color(secondary)
                .child(env_color::marker(color, cx))
                .child(div().truncate().child(name.to_owned()))
                .into_any_element()
        };
        let head = row(
            [div().into_any_element(), side(&names[0]), side(&names[1])],
            None,
        );
        let rows = differences.iter().enumerate().map(|(ix, one)| {
            let (name, place) = label_of(one);
            let label = h_flex()
                .flex_wrap()
                .gap_x_1p5()
                .child(
                    div()
                        .min_w_0()
                        .when(place.is_some(), |d| {
                            d.font_family("JetBrains Mono").text_size(px(12.5))
                        })
                        .font_medium()
                        .child(name.clone()),
                )
                .children(
                    place
                        .clone()
                        .map(|place| div().text_size(px(12.0)).text_color(secondary).child(place)),
                );
            let value = |value: Option<&String>| {
                let (text, there) = value_of(one, value);
                div()
                    .when(there, |d| {
                        d.font_family("JetBrains Mono").text_size(px(12.5))
                    })
                    .when(!there, |d| d.text_color(secondary))
                    .child(text)
                    .into_any_element()
            };
            let said = [
                format!("{} {}", name, place.unwrap_or_default()),
                format!("{}: {}", names[0], value_of(one, one.from.as_ref()).0),
                format!("{}: {}", names[1], value_of(one, one.to.as_ref()).0),
                if one.breaks { "breaks callers" } else { "" }.to_owned(),
            ];
            row(
                [
                    label.into_any_element(),
                    value(one.from.as_ref()),
                    value(one.to.as_ref()),
                ],
                one.breaks.then(|| breaks_mark(cx).into_any_element()),
            )
            .id(("spec-apart", ix))
            .role(Role::ListItem)
            .aria_label(said.join(", ").trim_end_matches(", ").to_owned())
            .border_t_1()
            .border_color(border)
        });
        boxed("spec-apart-values", "Differences", cx)
            .child(head)
            .children(rows)
    }
}

#[cfg(test)]
impl ApiSpecView {
    pub fn show_compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Compare, window, cx);
    }

    pub fn choose_compared(&mut self, side: usize, name: &str, cx: &mut Context<Self>) {
        self.pick_compared(side, name.to_owned(), cx);
    }

    /// The comparison as text: the two, the list with the operation shown
    /// marked, and what differs in that one.
    pub fn compared(&self) -> Vec<String> {
        let Some(names) = self
            .compared_names()
            .filter(|_| self.section == Section::Compare)
        else {
            return Vec::new();
        };
        let titles = names
            .each_ref()
            .map(|name| self.place(name).map_or_default(called));
        let mut out = vec![titles.join(" > ")];
        let across = match &self.comparing.found {
            None => return out,
            Some(Found::NotSynced(name)) => {
                out.push(format!("{name} isn't synced"));
                return out;
            }
            Some(Found::Failed(why)) => {
                out.push(why.to_string());
                return out;
            }
            Some(Found::Ready(across)) => across,
        };
        if across.count() == 0 {
            out.push("the same".to_owned());
            return out;
        }
        let rows = self.compare_rows();
        let shown = self.compared_row(&rows);
        for (at, row) in rows.iter().enumerate() {
            out.push(match row {
                Row::Heading(label) => format!("# {label}"),
                Row::Operation(which, ix) => {
                    let one = listed(across, *which, *ix).unwrap();
                    format!(
                        "{}{}{}",
                        if shown == Some(at) { "* " } else { "" },
                        one.title,
                        if one.breaks { ": breaks" } else { "" }
                    )
                }
            });
        }
        if let Some(Row::Operation(Which::Different, ix)) = shown.and_then(|at| rows.get(at)) {
            for one in &across.different[*ix].differences {
                let side = |side: &Option<String>| side.clone().unwrap_or_else(|| "-".to_owned());
                out.push(format!(
                    "{} {}: {} > {}{}",
                    one.place,
                    one.name,
                    side(&one.from),
                    side(&one.to),
                    if one.breaks { ", breaks" } else { "" }
                ));
            }
        }
        out
    }
}
