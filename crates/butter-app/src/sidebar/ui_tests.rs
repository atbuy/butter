//! The sidebar driven as a person would: keys, clicks and drags in a
//! headless window, with the results checked on disk.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use butter_core::collection::{Collection, Kind};
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, Modifiers, MouseButton,
    MouseDownEvent, MouseUpEvent, ParentElement as _, Point, Render, Styled as _, Subscription,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use gpui_component::Root;

use super::{ROW_HEIGHT, Sidebar, SidebarEvent, TOOLBAR_HEIGHT};
use crate::settings::Appearance;

/// The sidebar alone, reloading the collection whenever it asks, as the
/// workspace does.
struct Harness {
    sidebar: Entity<Sidebar>,
    notices: Vec<String>,
    /// Open, move and delete events, in order.
    events: Vec<String>,
    _subscription: Subscription,
}

impl Harness {
    fn new(root: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::apply(Appearance::Dark, window, cx);
        let collection = Arc::new(Collection::open(root).unwrap());
        let sidebar = cx.new(|cx| Sidebar::new(collection, cx));
        let root = root.to_path_buf();
        let subscription = cx.subscribe_in(
            &sidebar,
            window,
            move |this, sidebar, event, window, cx| match event {
                SidebarEvent::Changed => {
                    let collection = Arc::new(Collection::open(&root).unwrap());
                    sidebar.update(cx, |s, cx| s.set_collection(collection, window, cx));
                }
                SidebarEvent::Notice(message) => this.notices.push(message.clone()),
                SidebarEvent::Open { path, keep } => {
                    this.events.push(format!("open {} {keep}", path.display()));
                }
                SidebarEvent::Moved { old, new } => {
                    this.events
                        .push(format!("move {} {}", old.display(), new.display()));
                }
                SidebarEvent::Deleted(path) => {
                    this.events.push(format!("delete {}", path.display()));
                }
                SidebarEvent::OpenMock => this.events.push("mock".to_owned()),
                SidebarEvent::OpenSpec(dir) => {
                    this.events.push(format!("spec {}", dir.display()));
                }
                SidebarEvent::OpenSettings(path) => {
                    this.events.push(format!("settings {}", path.display()));
                }
                SidebarEvent::Export(path) => {
                    this.events.push(format!("export {}", path.display()));
                }
                SidebarEvent::Run(path) => {
                    this.events.push(format!("run {}", path.display()));
                }
                SidebarEvent::SendSeveral(path) => {
                    this.events.push(format!("send several {}", path.display()));
                }
                SidebarEvent::CompareEnvironments(_) => {}
                SidebarEvent::NewExample(path) => {
                    this.events.push(format!("new example {}", path.display()));
                }
                SidebarEvent::OpenExampleAsRequest(path) => {
                    this.events.push(format!("as request {}", path.display()));
                }
                SidebarEvent::ExamplesChanged(path, change) => {
                    this.events.push(format!("{} {change:?}", path.display()));
                }
                SidebarEvent::SendTogether(paths) => {
                    let paths: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
                    this.events.push(format!("send {}", paths.join(" ")));
                }
                SidebarEvent::GitHistory(path) => {
                    this.events.push(format!("git history {}", path.display()));
                }
                SidebarEvent::CopyAs { path, language } => {
                    this.events
                        .push(format!("copy {} {}", path.display(), language.key()));
                }
            },
        );
        window.focus(&sidebar.focus_handle(cx), cx);
        Self {
            sidebar,
            notices: Vec::new(),
            events: Vec::new(),
            _subscription: subscription,
        }
    }
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.sidebar.clone())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    harness: Entity<Harness>,
}

/// A copy of the Butter-format test collection, open in a sidebar.
fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
        crate::actions::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    let mut harness = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Harness::new(&root, window, cx));
        harness = Some(view.clone());
        Root::new(view, window, cx)
    });
    cx.simulate_resize(size(px(300.), px(600.)));
    cx.run_until_parked();
    let fixture = Fixture {
        _dir: dir,
        root,
        harness: harness.unwrap(),
    };
    (fixture, cx)
}

pub(crate) fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

impl Fixture {
    fn sidebar(&self, cx: &mut VisualTestContext) -> Entity<Sidebar> {
        cx.read_entity(&self.harness, |h, _| h.sidebar.clone())
    }

    /// The rows as shown: indented names, folders with a slash.
    fn rows(&self, cx: &mut VisualTestContext) -> Vec<String> {
        let sidebar = self.sidebar(cx);
        cx.read_entity(&sidebar, |s, _| {
            s.rows
                .iter()
                .map(|r| {
                    let slash = if r.kind == super::RowKind::Folder {
                        "/"
                    } else {
                        ""
                    };
                    format!("{}{}{slash}", "  ".repeat(r.depth), r.name)
                })
                .collect()
        })
    }

    fn selected(&self, cx: &mut VisualTestContext) -> Option<PathBuf> {
        let sidebar = self.sidebar(cx);
        cx.read_entity(&sidebar, |s, _| s.selected.clone())
    }

    fn notices(&self, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read_entity(&self.harness, |h, _| h.notices.clone())
    }

    fn events(&self, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read_entity(&self.harness, |h, _| h.events.clone())
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }
}

/// The middle of row `ix`, or a point `fraction` of the way down it.
fn row_point(ix: usize, fraction: f32) -> Point<gpui::Pixels> {
    #[allow(clippy::cast_precision_loss)]
    let y = TOOLBAR_HEIGHT + (ix as f32 + fraction) * ROW_HEIGHT;
    point(px(120.), px(y))
}

fn drag(cx: &mut VisualTestContext, from: Point<gpui::Pixels>, to: Point<gpui::Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=4_u8 {
        let t = f32::from(step) / 4.0;
        let at = point(from.x, from.y + (to.y - from.y) * t);
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
    }
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

const START: [&str; 7] = [
    "Authentication/",
    "  Log in",
    "Orders/",
    "  fulfilment/",
    "  List orders",
    "  Create order",
    "Health check",
];

#[gpui::test]
fn shows_the_tree_with_top_level_folders_open(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    assert_eq!(f.rows(cx), START);
}

#[gpui::test]
fn api_specs_have_rows_that_only_open(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sidebar = f.sidebar(cx);
    let place = |dir: &str| crate::session::SpecPlace {
        dir: dir.into(),
        file: f.root.join("openapi.yaml"),
        exists: true,
        address: None,
        changes: 0,
    };
    let specs = [place(""), place("orders")];
    sidebar.update(cx, |s, cx| s.set_specs(&specs, cx));
    cx.run_until_parked();
    let mut rows = START.to_vec();
    rows.insert(3, "  API spec");
    rows.insert(0, "API spec");
    rows.insert(1, "Mock server");
    assert_eq!(f.rows(cx), rows);

    cx.simulate_click(row_point(0, 0.5), Modifiers::none());
    cx.simulate_click(row_point(5, 0.5), Modifiers::none());
    cx.simulate_keystrokes("enter");
    assert_eq!(f.events(cx), ["spec ", "spec orders", "spec orders"]);

    // Neither renamed, deleted, duplicated nor dragged.
    cx.simulate_keystrokes("f2 delete ctrl-d");
    drag(cx, row_point(5, 0.5), row_point(2, 0.5));
    assert_eq!(f.rows(cx), rows);
    assert_eq!(f.notices(cx), [""; 0]);
    cx.simulate_keystrokes("left");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("orders")));
    cx.simulate_keystrokes("left");
    assert!(!f.rows(cx).contains(&"  API spec".to_owned()));

    // Shown from its tab, its folder opens.
    let tab = crate::api_spec_view::tab_path(Path::new("orders"));
    sidebar.update(cx, |s, cx| s.show(&tab, cx));
    assert_eq!(f.rows(cx), rows);

    // Without any, the collection's is there to add one.
    sidebar.update(cx, |s, cx| s.set_specs(&[], cx));
    let mut rows = START.to_vec();
    rows.insert(0, "API spec");
    rows.insert(1, "Mock server");
    assert_eq!(f.rows(cx), rows);
    f.events(cx);
    cx.simulate_click(row_point(0, 0.5), Modifiers::none());
    assert_eq!(f.events(cx).last().map(String::as_str), Some("spec "));

    // The mock server's only opens it, and says whether it runs.
    cx.simulate_click(row_point(1, 0.5), Modifiers::none());
    cx.simulate_keystrokes("enter f2 delete ctrl-d");
    assert!(
        f.events(cx)
            .ends_with(&["mock".to_owned(), "mock".to_owned()])
    );
    assert_eq!(f.rows(cx), rows);
    assert!(cx.debug_bounds("mock-running").is_none());
    sidebar.update(cx, |s, cx| s.set_mock_runs(true, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("mock-running").is_some());
}

#[gpui::test]
fn arrow_keys_move_the_selection_and_open_and_close_folders(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("auth")));
    cx.simulate_keystrokes("left");
    assert_eq!(f.rows(cx)[..2], ["Authentication/", "Orders/"]);
    cx.simulate_keystrokes("right");
    assert_eq!(f.rows(cx), START);
    cx.simulate_keystrokes("right");
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("auth/login.butter"))
    );
    cx.simulate_keystrokes("left");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("auth")));
    cx.simulate_keystrokes("end");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("health.butter")));
    cx.simulate_keystrokes("home down down down enter");
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/fulfilment"))
    );
    assert_eq!(f.rows(cx)[4], "    Mark as shipped");
}

#[gpui::test]
fn clicking_selects_and_opens_or_closes_folders(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_click(row_point(4, 0.5), Modifiers::none());
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/list-orders.butter"))
    );
    cx.simulate_click(row_point(0, 0.5), Modifiers::none());
    assert_eq!(f.rows(cx).len(), START.len() - 1);
    // A click on a request previews it; Enter keeps it open.
    cx.simulate_keystrokes("end enter");
    assert_eq!(
        f.events(cx),
        [
            "open orders/list-orders.butter false",
            "open health.butter true"
        ]
    );
}

#[gpui::test]
fn a_folder_closes_and_opens_as_fast_as_it_is_clicked(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let at = row_point(0, 0.5);
    // Quick clicks count up, as those of a double click do.
    for (click_count, rows) in [(1, 6), (2, 7), (3, 6), (4, 7)] {
        cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count,
        });
        cx.run_until_parked();
        assert_eq!(f.rows(cx).len(), rows, "after click {click_count}");
    }
}

#[gpui::test]
fn the_row_under_the_pointer_is_drawn_again_to_light_up(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sidebar = f.sidebar(cx);
    let drawn = Rc::new(Cell::new(0));
    let _watch = cx.update(|_, cx| {
        let drawn = drawn.clone();
        cx.observe(&sidebar, move |_, _| drawn.set(drawn.get() + 1))
    });
    // A folder, then a request.
    for row in [0, 1] {
        let before = drawn.get();
        cx.simulate_mouse_move(row_point(row, 0.5), None, Modifiers::none());
        cx.run_until_parked();
        assert!(drawn.get() > before, "row {row} stayed as it was");
    }
}

#[gpui::test]
fn f2_renames_the_file_and_the_request(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down f2");
    cx.simulate_input("Sign in");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(f.read("auth/sign-in.butter").contains("name = \"Sign in\""));
    assert!(!f.root.join("auth/login.butter").exists());
    assert_eq!(f.events(cx), ["move auth/login.butter auth/sign-in.butter"]);
    assert_eq!(f.rows(cx)[1], "  Sign in");
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("auth/sign-in.butter"))
    );
}

/// The Space key, which `simulate_input` doesn't press: it opens and closes
/// folders in the tree.
#[gpui::test]
fn names_can_have_spaces(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down f2 a space b enter");
    cx.run_until_parked();
    assert!(f.read("auth/a-b.butter").contains("name = \"a b\""));

    let sidebar = f.sidebar(cx);
    for (kind, row) in [(Kind::Request, "  c d"), (Kind::Folder, "  c d/")] {
        sidebar.update(cx, |s, cx| s.new_item(kind, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("c space d enter");
        cx.run_until_parked();
        let rows = f.rows(cx);
        assert!(rows.iter().any(|r| r == row), "{rows:?}");
    }

    // In the tree it still opens and closes.
    cx.simulate_keystrokes("home");
    let open = f.rows(cx).len();
    cx.simulate_keystrokes("space");
    assert!(f.rows(cx).len() < open);
}

#[gpui::test]
fn escape_cancels_a_rename(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down f2");
    cx.simulate_input("Nope");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(f.root.join("auth/login.butter").exists());
    assert_eq!(f.rows(cx), START);
    // The keys work on the tree again.
    cx.simulate_keystrokes("down");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("orders")));
}

#[gpui::test]
fn tree_keys_dont_act_while_a_name_is_typed(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down f2 down up ctrl-d");
    cx.simulate_input("Sign in");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(f.rows(cx)[..3], ["Authentication/", "  Sign in", "Orders/"]);
    assert!(!f.root.join("auth/login-copy.butter").exists());
}

#[gpui::test]
fn renaming_a_folder_keeps_it_open_and_selected(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down down f2");
    cx.simulate_input("Purchases");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("purchases")));
    assert_eq!(f.rows(cx)[2..4], ["Purchases/", "  fulfilment/"]);
}

#[gpui::test]
fn a_new_request_goes_in_the_selected_folder_and_is_named_right_away(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down down");
    let sidebar = f.sidebar(cx);
    sidebar.update(cx, |s, cx| s.new_item(Kind::Request, cx));
    cx.run_until_parked();
    assert!(f.root.join("orders/new-request.butter").exists());
    cx.simulate_input("Get order");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        f.read("orders/get-order.butter")
            .contains("name = \"Get order\"")
    );
    assert_eq!(f.rows(cx)[6], "  Get order");
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/get-order.butter"))
    );
}

#[gpui::test]
fn a_new_folder_next_to_a_request_goes_in_its_folder(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_click(row_point(4, 0.5), Modifiers::none());
    let sidebar = f.sidebar(cx);
    sidebar.update(cx, |s, cx| s.new_item(Kind::Folder, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(
        f.read("orders/new-folder/folder.butter")
            .contains("New folder")
    );
    assert_eq!(f.rows(cx)[4], "  New folder/");
}

#[gpui::test]
fn ctrl_d_duplicates_after_the_original(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_click(row_point(4, 0.5), Modifiers::none());
    cx.simulate_keystrokes("ctrl-d");
    cx.run_until_parked();
    assert_eq!(f.rows(cx)[5], "  List orders copy");
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/list-orders-copy.butter"))
    );
}

#[gpui::test]
fn delete_asks_first_then_selects_the_next_row(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_click(row_point(4, 0.5), Modifiers::none());
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert!(
        f.root.join("orders/list-orders.butter").exists(),
        "deleted without asking"
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!f.root.join("orders/list-orders.butter").exists());
    assert_eq!(
        f.events(cx).last().map(String::as_str),
        Some("delete orders/list-orders.butter")
    );
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/create-order.butter"))
    );
}

#[gpui::test]
fn deleting_can_be_cancelled(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_click(row_point(2, 0.5), Modifiers::none());
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(f.root.join("orders").exists());
}

#[gpui::test]
fn dragging_onto_a_folder_moves_the_file_into_it(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    drag(cx, row_point(6, 0.5), row_point(0, 0.5));
    assert!(f.root.join("auth/health.butter").exists());
    assert!(!f.root.join("health.butter").exists());
    assert_eq!(
        f.rows(cx)[..3],
        ["Authentication/", "  Log in", "  Health check"]
    );
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("auth/health.butter"))
    );
}

#[gpui::test]
fn dragging_between_requests_reorders_them(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    drag(cx, row_point(5, 0.5), row_point(4, 0.2));
    assert_eq!(f.rows(cx)[4..6], ["  Create order", "  List orders"]);
    assert!(f.read("orders/create-order.butter").contains("order = 1"));
    assert!(f.read("orders/list-orders.butter").contains("order = 2"));
}

#[gpui::test]
fn dragging_below_the_last_row_moves_to_the_top_level(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    drag(cx, row_point(1, 0.5), row_point(10, 0.5));
    assert!(f.root.join("login.butter").exists());
    assert_eq!(f.rows(cx).last().map(String::as_str), Some("Log in"));
}

#[gpui::test]
fn a_folder_cant_be_dropped_into_itself(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    drag(cx, row_point(2, 0.5), row_point(3, 0.5));
    assert_eq!(f.rows(cx), START);
    assert_eq!(f.notices(cx), Vec::<String>::new());
}

#[gpui::test]
fn right_click_selects_the_row(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_mouse_down(row_point(5, 0.5), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row_point(5, 0.5), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/create-order.butter"))
    );
}

/// The cursor asked for where the mouse is.
fn cursor(cx: &VisualTestContext) -> serde_json::Value {
    cx.read(|cx| cx.debug_state()["windows"][0]["cursor_style"].clone())
}

#[gpui::test]
fn menu_items_show_the_pointer(cx: &mut TestAppContext) {
    let (_f, cx) = open(cx);
    let at = row_point(0, 0.5);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    // The menu opens at the pointer; its first item is just inside.
    cx.simulate_mouse_move(at + point(px(40.), px(16.)), None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cursor(cx), "PointingHand");
    // Its padding is not an item.
    cx.simulate_mouse_move(at + point(px(40.), px(2.)), None, Modifiers::none());
    cx.run_until_parked();
    assert_ne!(cursor(cx), "PointingHand");
}

#[gpui::test]
fn files_changed_elsewhere_show_after_a_reload(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down");
    fs::remove_file(f.root.join("auth/login.butter")).unwrap();
    fs::write(
        f.root.join("ping.butter"),
        "name = \"Ping\"\nmethod = \"HEAD\"\n",
    )
    .unwrap();
    let sidebar = f.sidebar(cx);
    let collection = Arc::new(Collection::open(&f.root).unwrap());
    cx.update(|window, cx| sidebar.update(cx, |s, cx| s.set_collection(collection, window, cx)));
    let rows = f.rows(cx);
    assert_eq!(rows[..2], ["Authentication/", "Orders/"]);
    assert!(rows.contains(&"Ping".to_owned()));
    // The deleted request was selected; nothing is now.
    assert_eq!(f.selected(cx), None);
}

#[gpui::test]
fn folders_open_their_settings(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down down");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("orders")));
    cx.dispatch_action(crate::actions::FolderSettings);
    cx.run_until_parked();
    assert_eq!(f.events(cx), ["settings orders"]);
    // A request has no settings of its own.
    cx.simulate_keystrokes("down down");
    cx.dispatch_action(crate::actions::FolderSettings);
    cx.run_until_parked();
    assert_eq!(f.events(cx), ["settings orders"]);
}

#[gpui::test]
fn ctrl_shift_enter_runs_the_folder_or_the_request_s_folder(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("down down down");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("orders")));
    cx.simulate_keystrokes("ctrl-shift-enter");
    cx.run_until_parked();
    assert_eq!(f.events(cx), ["run orders"]);
    // On a request, its folder runs.
    cx.simulate_keystrokes("down down");
    let request = f.selected(cx).unwrap();
    cx.dispatch_action(crate::actions::RunFolder);
    cx.run_until_parked();
    let folder = request.parent().unwrap().display().to_string();
    assert_eq!(
        f.events(cx),
        ["run orders".to_owned(), format!("run {folder}")]
    );
}

#[gpui::test]
fn git_marks_changed_files_and_the_folders_holding_them(cx: &mut TestAppContext) {
    use butter_core::git::{Branch, FileState, Status};
    use std::collections::BTreeMap;

    let (f, cx) = open(cx);
    let sidebar = f.sidebar(cx);
    let states = |cx: &mut VisualTestContext| {
        cx.read_entity(&sidebar, |s, _| {
            s.rows
                .iter()
                .filter_map(|r| Some(format!("{} {}", r.name, s.git_state(r)?.as_str())))
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(states(cx), Vec::<String>::new());

    let mut files = BTreeMap::new();
    files.insert(
        PathBuf::from("orders/list-orders.butter"),
        FileState::Modified,
    );
    files.insert(
        PathBuf::from("orders/create-order.butter"),
        FileState::Conflicted,
    );
    files.insert(PathBuf::from("health.butter"), FileState::New);
    let git = Status {
        branch: Branch::Named("main".into()),
        files,
        ..Status::default()
    };
    cx.update(|_, cx| {
        sidebar.update(cx, |s, cx| s.set_git_status(Some(Arc::new(git)), cx));
    });
    cx.run_until_parked();
    let states = states(cx);
    assert!(
        states.contains(&"Orders conflicted".to_owned()),
        "{states:?}"
    );
    assert!(
        states.contains(&"List orders changed".to_owned()),
        "{states:?}"
    );
    assert!(
        states.contains(&"Create order conflicted".to_owned()),
        "{states:?}"
    );
    assert!(
        states.contains(&"Health check new".to_owned()),
        "{states:?}"
    );

    // A request's Git history is a request's alone.
    cx.simulate_keystrokes("down down down");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("orders")));
    cx.dispatch_action(crate::actions::GitHistory);
    cx.simulate_keystrokes("right down");
    cx.run_until_parked();
    let selected = f.selected(cx).unwrap();
    cx.dispatch_action(crate::actions::GitHistory);
    cx.run_until_parked();
    assert_eq!(
        f.events(cx),
        [format!("git history {}", selected.display())]
    );
}

// Selecting several requests.

impl Fixture {
    /// The names of the requests selected together, in the tree's order.
    fn picked(&self, cx: &mut VisualTestContext) -> Vec<String> {
        let sidebar = self.sidebar(cx);
        cx.read_entity(&sidebar, |s, _| {
            s.rows
                .iter()
                .filter(|r| s.picked.contains(&r.path))
                .map(|r| r.name.to_string())
                .collect()
        })
    }
}

#[gpui::test]
fn shift_and_the_arrows_select_requests_and_skip_folders(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    // From Log in, over Orders and fulfilment.
    cx.simulate_keystrokes("home down shift-down");
    assert_eq!(f.picked(cx), ["Log in", "List orders"]);
    cx.simulate_keystrokes("shift-down shift-down shift-down");
    assert_eq!(
        f.picked(cx),
        ["Log in", "List orders", "Create order", "Health check"]
    );
    // Back up takes them out again, down to the one it started from.
    cx.simulate_keystrokes("shift-up shift-up");
    assert_eq!(f.picked(cx), ["Log in", "List orders"]);
    cx.simulate_keystrokes("shift-up");
    assert_eq!(f.picked(cx), Vec::<String>::new());
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("auth/login.butter"))
    );
    // Going up from below selects upwards; an arrow alone selects one row.
    cx.simulate_keystrokes("end shift-up");
    assert_eq!(f.picked(cx), ["Create order", "Health check"]);
    cx.simulate_keystrokes("up");
    assert_eq!(f.picked(cx), Vec::<String>::new());
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/list-orders.butter"))
    );
    assert_eq!(f.events(cx), Vec::<String>::new(), "nothing was opened");
}

#[gpui::test]
fn ctrl_and_shift_clicks_select_requests(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let ctrl = cx.update(|_, cx| Modifiers::secondary_key(cx));
    cx.simulate_click(row_point(1, 0.5), Modifiers::none());
    cx.simulate_click(row_point(6, 0.5), ctrl);
    cx.simulate_click(row_point(4, 0.5), ctrl);
    assert_eq!(f.picked(cx), ["Log in", "List orders", "Health check"]);
    // Folders can't be sent, so they aren't added, opened or closed.
    cx.simulate_click(row_point(2, 0.5), ctrl);
    assert_eq!(f.picked(cx).len(), 3);
    assert_eq!(f.rows(cx), START);
    cx.simulate_click(row_point(1, 0.5), ctrl);
    assert_eq!(f.picked(cx), ["List orders", "Health check"]);
    // Taking out all but one leaves that one selected as usual.
    cx.simulate_click(row_point(6, 0.5), ctrl);
    assert_eq!(f.picked(cx), Vec::<String>::new());
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("orders/list-orders.butter"))
    );

    cx.simulate_click(row_point(1, 0.5), Modifiers::none());
    cx.simulate_click(row_point(5, 0.5), Modifiers::shift());
    assert_eq!(f.picked(cx), ["Log in", "List orders", "Create order"]);
    // Another Shift+click starts from the same place.
    cx.simulate_click(row_point(4, 0.5), Modifiers::shift());
    assert_eq!(f.picked(cx), ["Log in", "List orders"]);
    assert_eq!(
        f.events(cx),
        [
            "open auth/login.butter false",
            "open auth/login.butter false"
        ],
        "only plain clicks open"
    );
}

#[gpui::test]
fn requests_selected_together_are_sent_in_the_tree_s_order(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("end shift-up shift-up");
    // Ctrl+Enter is the window's key; the list alone gets its command.
    cx.dispatch_action(crate::actions::SendRequest);
    let sent = "send orders/list-orders.butter orders/create-order.butter health.butter";
    assert_eq!(f.events(cx), [sent]);

    // The right-click menu sends them too, and keeps them selected.
    cx.simulate_mouse_down(row_point(5, 0.5), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row_point(5, 0.5), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(f.picked(cx).len(), 3);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(f.events(cx), [sent, sent]);
    // On another row, the menu is that row's.
    cx.simulate_mouse_down(row_point(1, 0.5), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(f.picked(cx), Vec::<String>::new());
    assert_eq!(
        f.selected(cx).as_deref(),
        Some(Path::new("auth/login.butter"))
    );
}

#[gpui::test]
fn keys_for_one_item_do_nothing_with_several_selected(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("end shift-up f2 ctrl-d delete");
    cx.run_until_parked();
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    let sidebar = f.sidebar(cx);
    assert!(cx.read_entity(&sidebar, |s, _| s.renaming.is_none()));
    assert_eq!(f.rows(cx), START);
    assert_eq!(f.picked(cx).len(), 2);
}

#[gpui::test]
fn requests_no_longer_shown_are_no_longer_selected(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.simulate_keystrokes("end shift-up shift-up shift-up");
    assert_eq!(f.picked(cx).len(), 4);
    let sidebar = f.sidebar(cx);
    // Closing Orders hides two of them.
    sidebar.update(cx, |s, cx| s.set_expanded(2, false, cx));
    assert_eq!(f.picked(cx), ["Log in", "Health check"]);
    // One deleted elsewhere leaves the other selected as usual.
    fs::remove_file(f.root.join("auth/login.butter")).unwrap();
    let collection = Arc::new(Collection::open(&f.root).unwrap());
    sidebar.update_in(cx, |s, window, cx| s.set_collection(collection, window, cx));
    assert_eq!(f.picked(cx), Vec::<String>::new());
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new("health.butter")));
}

// Saved examples.

const LIST: &str = "orders/list-orders.butter";

/// Gives "List orders" examples with these names, and opens it in the tree.
fn with_examples<'a>(
    names: &[&str],
    cx: &'a mut TestAppContext,
) -> (Fixture, &'a mut VisualTestContext) {
    let (f, cx) = open(cx);
    add_examples(&f.root, names);
    let sidebar = f.sidebar(cx);
    let collection = Arc::new(Collection::open(&f.root).unwrap());
    cx.update(|window, cx| sidebar.update(cx, |s, cx| s.set_collection(collection, window, cx)));
    cx.run_until_parked();
    // Closed until asked for.
    assert_eq!(f.rows(cx), START);
    cx.simulate_click(row_point(4, 0.5), Modifiers::none());
    cx.simulate_keystrokes("right");
    assert_eq!(f.rows(cx).len(), START.len() + names.len());
    (f, cx)
}

fn add_examples(root: &Path, names: &[&str]) {
    crate::examples::edit(root, Path::new(LIST), |file| {
        for (ix, name) in names.iter().enumerate() {
            let request = file.request();
            let json = butter_core::model::ContentKind::Json;
            let status = Some(200 + u16::try_from(ix).unwrap());
            let example = butter_core::example::by_hand(&request, name, (status, ""), json);
            file.insert_example(ix, &example)?;
        }
        Ok(())
    })
    .unwrap();
}

fn example_names(root: &Path) -> Vec<String> {
    let file = butter_core::collection::RequestFile::open(root.join(LIST)).unwrap();
    let all = file.examples().unwrap();
    all.into_iter().map(|e| e.name).collect()
}

#[gpui::test]
fn a_request_opens_to_its_examples(cx: &mut TestAppContext) {
    let (f, cx) = with_examples(&["Two orders", "None"], cx);
    assert_eq!(f.rows(cx)[5..7], ["    Two orders", "    None"]);
    cx.simulate_keystrokes("right");
    let first = PathBuf::from("orders/list-orders.butter/example:0");
    assert_eq!(f.selected(cx), Some(first));
    // Left goes to the request, then closes it.
    cx.simulate_keystrokes("left");
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new(LIST)));
    cx.simulate_keystrokes("left");
    assert_eq!(f.rows(cx), START);

    // The chevron opens it without opening the request's tab.
    let before = f.events(cx);
    let caret = cx.debug_bounds("examples-4").expect("no chevron");
    cx.simulate_click(caret.center(), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(f.rows(cx).len(), START.len() + 2);
    assert_eq!(f.events(cx), before);
}

#[gpui::test]
fn examples_are_renamed_duplicated_and_deleted(cx: &mut TestAppContext) {
    let (f, cx) = with_examples(&["Two orders", "None"], cx);
    cx.simulate_keystrokes("right f2");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Some orders");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(example_names(&f.root), ["Some orders", "None"]);
    assert_eq!(f.rows(cx)[5], "    Some orders");

    cx.simulate_keystrokes("ctrl-d");
    cx.run_until_parked();
    let names = ["Some orders", "Some orders copy", "None"];
    assert_eq!(example_names(&f.root), names);
    let copy = PathBuf::from("orders/list-orders.butter/example:1");
    assert_eq!(f.selected(cx), Some(copy.clone()));

    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert_eq!(example_names(&f.root), names, "deleted without asking");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(example_names(&f.root), ["Some orders", "None"]);
    // The one that took its place.
    assert_eq!(f.selected(cx), Some(copy));
    let events = f.events(cx);
    assert!(events.contains(&format!("{LIST} Added(1)")), "{events:?}");
    assert!(events.contains(&format!("{LIST} Removed(1)")), "{events:?}");

    // The request with the last one.
    for _ in 0..2 {
        // The dialog gives the focus back once it has faded out.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
        cx.simulate_keystrokes("delete");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }
    assert_eq!(example_names(&f.root), Vec::<String>::new());
    assert_eq!(f.selected(cx).as_deref(), Some(Path::new(LIST)));
    assert_eq!(f.notices(cx), Vec::<String>::new());
}

#[gpui::test]
fn dragging_reorders_a_request_s_examples_only(cx: &mut TestAppContext) {
    let (f, cx) = with_examples(&["A", "B", "C"], cx);
    drag(cx, row_point(5, 0.5), row_point(7, 0.8));
    assert_eq!(example_names(&f.root), ["B", "C", "A"]);
    drag(cx, row_point(7, 0.5), row_point(6, 0.2));
    assert_eq!(example_names(&f.root), ["B", "A", "C"]);
    // Not out of its request.
    drag(cx, row_point(5, 0.5), row_point(0, 0.5));
    assert_eq!(example_names(&f.root), ["B", "A", "C"]);
    // A request dropped on an example goes after the example's request.
    drag(cx, row_point(9, 0.5), row_point(6, 0.5));
    let folder = "  Health check";
    assert_eq!(f.rows(cx)[8], folder, "{:?}", f.rows(cx));
}

#[gpui::test]
fn an_example_s_row_says_its_status_and_offers_its_commands(cx: &mut TestAppContext) {
    let (f, cx) = with_examples(&["Two orders"], cx);
    let sidebar = f.sidebar(cx);
    let said = cx.read_entity(&sidebar, |s, _| super::row_description(&s.rows[5]));
    assert_eq!(said.as_deref(), Some("200 OK"));

    cx.simulate_mouse_down(row_point(5, 0.5), MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row_point(5, 0.5), MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let events = f.events(cx);
    let wanted = format!("as request {LIST}/example:0");
    assert!(events.contains(&wanted), "{events:?}");

    // A new request goes in the folder of the example's request.
    sidebar.update(cx, |s, cx| s.new_item(Kind::Request, cx));
    cx.run_until_parked();
    let selected = f.selected(cx).unwrap();
    assert_eq!(selected.parent(), Some(Path::new("orders")));
}

#[gpui::test]
fn a_change_to_the_examples_marks_the_request(cx: &mut TestAppContext) {
    use butter_core::git::{FileState, Status};

    let (f, cx) = with_examples(&["Two orders"], cx);
    let mut git = Status::default();
    git.files.insert(
        PathBuf::from("orders/list-orders.examples.toml"),
        FileState::New,
    );
    let sidebar = f.sidebar(cx);
    cx.update(|_, cx| {
        sidebar.update(cx, |s, cx| s.set_git_status(Some(Arc::new(git)), cx));
    });
    let state = |ix: usize, cx: &mut VisualTestContext| {
        cx.read_entity(&sidebar, |s, _| s.git_state(&s.rows[ix]))
    };
    assert_eq!(state(4, cx), Some(FileState::Modified));
    assert_eq!(state(5, cx), None);
}
