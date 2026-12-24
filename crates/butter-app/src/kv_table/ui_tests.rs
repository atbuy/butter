//! The table driven by typing and clicking in a headless window.

use butter_core::model::KeyValue;
use gpui::{
    AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use gpui_component::Root;

use super::{KvTable, KvTableEvent, Options, Shape};

struct Fixture {
    table: Entity<KvTable>,
    changes: std::rc::Rc<std::cell::Cell<usize>>,
}

fn open<'a>(
    shape: Shape,
    pairs: &[KeyValue],
    cx: &'a mut TestAppContext,
) -> (Fixture, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
    });
    let changes = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut table = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::theme::apply(crate::settings::Appearance::Dark, window, cx);
        let t = cx.new(|cx| {
            KvTable::new(
                "t",
                Options::new(shape, ["Name", "Value"]),
                pairs,
                window,
                cx,
            )
        });
        let seen = changes.clone();
        cx.subscribe(&t, move |_, _, KvTableEvent::Changed, _| {
            seen.set(seen.get() + 1);
        })
        .detach();
        table = Some(t.clone());
        Root::new(t, window, cx)
    });
    cx.simulate_resize(size(px(700.), px(500.)));
    cx.run_until_parked();
    (
        Fixture {
            table: table.unwrap(),
            changes,
        },
        cx,
    )
}

impl Fixture {
    fn pairs(&self, cx: &mut VisualTestContext) -> Vec<KeyValue> {
        cx.read_entity(&self.table, |t, _| t.pairs().to_vec())
    }

    fn type_in(&self, row: usize, value: bool, text: &str, cx: &mut VisualTestContext) {
        let input = cx.read_entity(&self.table, |t, _| t.cell(row, value));
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("end");
        cx.simulate_input(text);
        cx.run_until_parked();
    }
}

fn pairs() -> Vec<KeyValue> {
    vec![
        KeyValue::new("Accept", "application/json"),
        KeyValue::new("X-Trace", "1"),
    ]
}

#[gpui::test]
fn typing_in_the_blank_row_adds_a_pair(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::Free, &pairs(), cx);
    assert_eq!(cx.read_entity(&f.table, |t, _| t.row_count()), 3);
    f.type_in(2, false, "X-New", cx);
    f.type_in(2, true, "yes", cx);
    let mut want = pairs();
    want.push(KeyValue::new("X-New", "yes"));
    assert_eq!(f.pairs(cx), want);
    // A new blank row waits below.
    assert_eq!(cx.read_entity(&f.table, |t, _| t.row_count()), 4);
    assert_eq!(f.changes.get(), "X-Newyes".len());
}

#[gpui::test]
fn editing_a_value_and_enter_report_once(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::Free, &pairs(), cx);
    f.type_in(1, true, "2", cx);
    assert_eq!(f.pairs(cx)[1].value, "12");
    assert_eq!(f.changes.get(), 1);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(f.changes.get(), 1, "Enter changed nothing");
}

#[gpui::test]
fn switches_and_remove_buttons_work(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::Free, &pairs(), cx);
    let switch = cx.debug_bounds("t-toggle-0").map(|b| b.center());
    cx.simulate_click(switch.expect("no switch"), Modifiers::none());
    cx.run_until_parked();
    assert!(!f.pairs(cx)[0].enabled, "{:?}", f.pairs(cx));
    // The remove button shows while the row is hovered.
    let remove = cx
        .debug_bounds("t-remove-1")
        .map(|b| b.center())
        .expect("no remove button");
    cx.simulate_mouse_move(remove, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_click(remove, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(f.pairs(cx).len(), 1);
    assert_eq!(f.pairs(cx)[0].name, "Accept");
}

#[gpui::test]
fn bulk_edit_shows_text_and_reads_it_back(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::Free, &pairs(), cx);
    f.table.update_in(cx, super::KvTable::toggle_bulk);
    cx.run_until_parked();
    let input = cx
        .read_entity(&f.table, |t, _| t.bulk_input())
        .expect("no text");
    assert_eq!(
        cx.read_entity(&input, |i, _| i.value().to_string()),
        "Accept: application/json\nX-Trace: 1"
    );
    cx.simulate_keystrokes("ctrl-end");
    cx.simulate_input("\n//Cookie: a=b");
    cx.run_until_parked();
    assert_eq!(f.pairs(cx).len(), 3);
    assert!(!f.pairs(cx)[2].enabled);
    // Back to rows, which show the text's pairs.
    f.table.update_in(cx, super::KvTable::toggle_bulk);
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&f.table, |t, _| t.row_count()), 4);
    let name = cx.read_entity(&f.table, |t, _| t.cell(2, false));
    assert_eq!(
        cx.read_entity(&name, |i, _| i.value().to_string()),
        "Cookie"
    );
}

#[gpui::test]
fn changes_from_elsewhere_are_not_reported(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::Free, &pairs(), cx);
    let replaced = vec![KeyValue::new("Only", "one")];
    f.table
        .update_in(cx, |t, window, cx| t.set_pairs(&replaced, window, cx));
    cx.run_until_parked();
    assert_eq!(f.pairs(cx), replaced);
    assert_eq!(cx.read_entity(&f.table, |t, _| t.row_count()), 2);
    assert_eq!(f.changes.get(), 0);
}

#[gpui::test]
fn fixed_names_take_values_only(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::FixedNames, &[KeyValue::new("id", "")], cx);
    assert_eq!(cx.read_entity(&f.table, |t, _| t.row_count()), 1);
    f.type_in(0, true, "42", cx);
    assert_eq!(f.pairs(cx), [KeyValue::new("id", "42")]);
    f.type_in(0, false, "x", cx);
    assert_eq!(f.pairs(cx)[0].name, "id", "the name changed");
}

#[gpui::test]
fn escape_takes_back_an_edit(cx: &mut TestAppContext) {
    let (f, cx) = open(Shape::Free, &pairs(), cx);
    f.type_in(1, true, "2", cx);
    assert_eq!(f.pairs(cx)[1].value, "12");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(f.pairs(cx), pairs());
    // A name typed in the blank row goes too, and leaves no pair behind.
    f.type_in(2, false, "X-New", cx);
    assert_eq!(f.pairs(cx).len(), 3);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(f.pairs(cx), pairs());
    assert_eq!(cx.read_entity(&f.table, |t, _| t.row_count()), 3);
}

#[gpui::test]
fn emptying_the_last_rows_keeps_the_one_being_typed_in(cx: &mut TestAppContext) {
    let rows = [
        KeyValue::new("Accept", "text/html"),
        KeyValue::new("", ""),
        KeyValue::new("X", ""),
    ];
    let (f, cx) = open(Shape::Free, &rows, cx);
    f.type_in(2, false, "Y", cx);
    let name = cx.read_entity(&f.table, |t, _| t.cell(2, false));
    cx.simulate_keystrokes("backspace backspace");
    cx.run_until_parked();
    assert_eq!(f.pairs(cx), rows[..1]);
    assert!(cx.update(|window, cx| name.focus_handle(cx).is_focused(window)));
    cx.simulate_input("Z");
    cx.run_until_parked();
    assert_eq!(f.pairs(cx)[2].name, "Z");
}

#[gpui::test]
fn typing_and_bulk_edit_keep_descriptions(cx: &mut TestAppContext) {
    let limit = KeyValue {
        about: butter_core::model::About {
            description: "The most to return.".into(),
            kind: "integer".into(),
            required: true,
        },
        ..KeyValue::new("limit", "20")
    };
    let pairs = [KeyValue::new("q", "mug"), limit.clone()];
    let (f, cx) = open(Shape::Free, &pairs, cx);
    let value = cx.read_entity(&f.table, |t, _| t.cell(1, true));
    value.update_in(cx, |input, window, cx| input.focus(window, cx));
    cx.simulate_input("0");
    let now = f.pairs(cx);
    assert_ne!(now[1].value, "20");
    assert_eq!(now[1].about, limit.about);

    // As text, a line taken out leaves the others with their own.
    f.table.update_in(cx, super::KvTable::toggle_bulk);
    let bulk = cx.read_entity(&f.table, |t, _| t.bulk_input()).unwrap();
    bulk.update_in(cx, |input, window, cx| input.focus(window, cx));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("limit: 5");
    cx.run_until_parked();
    let now = f.pairs(cx);
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].about, limit.about);
}
