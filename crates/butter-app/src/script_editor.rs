//! The Script and Tests sections of a request, folder or collection.
//!
//! [`ScriptsEditor`] holds the pre-request and post-response scripts, one
//! editor above the other. [`TestsEditor`] holds the assertions table (for a
//! request) and the test script. Both report edits and take new text without
//! reporting it, as when the file changed on disk. A blank script counts as
//! none, so saving removes its file.
//!
//! In a `.butter` collection each script can also be written in Python: a
//! switch above the scripts shows one language's or the other's.

use butter_core::model::KeyValue;
use butter_core::script::Phase;
use butter_core::script::help::Language;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_component::tab::TabBar;
use gpui_component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::code_editor::{CodeEditor, CodeEditorEvent};
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::script_help::{ScriptHelp, ScriptPlace};
use crate::theme;
use crate::ui;

pub enum ScriptEditorEvent {
    Changed,
}

/// One script: its editor and its text as last reported.
struct Script {
    title: &'static str,
    editor: Entity<CodeEditor>,
    text: Option<String>,
    _subscription: Subscription,
}

impl Script {
    /// A script of `phase` in `language`; with `place`, its editor helps
    /// with Butter's API and the variables.
    #[allow(clippy::too_many_arguments, reason = "each says what the script is")]
    fn new<V: EventEmitter<ScriptEditorEvent>>(
        title: &'static str,
        name: &'static str,
        language: Language,
        phase: Phase,
        text: Option<&str>,
        place: Option<&ScriptPlace>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Self {
        let id = match language {
            Language::JavaScript => "javascript",
            Language::Python => "python",
        };
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(name, id, text.unwrap_or_default(), None, window, cx);
            if let Some(place) = place {
                editor.set_help(ScriptHelp::new(language, phase, place.clone()), cx);
            }
            editor
        });
        let subscription = cx.subscribe(&editor, |_, _, CodeEditorEvent::Changed, cx| {
            cx.emit(ScriptEditorEvent::Changed);
        });
        Self {
            title,
            editor,
            text: text.map(str::to_owned),
            _subscription: subscription,
        }
    }

    /// Reads the editor. Returns whether the script changed.
    fn read(&mut self, cx: &gpui::App) -> bool {
        let text = self.editor.read(cx).text(cx);
        let script = (!text.trim().is_empty()).then_some(text);
        if script == self.text {
            return false;
        }
        self.text = script;
        true
    }

    fn set(&mut self, text: Option<&str>, window: &mut Window, cx: &mut gpui::App) {
        if self.text.as_deref() == text {
            return;
        }
        self.text = text.map(str::to_owned);
        let text = text.unwrap_or_default().to_owned();
        self.editor
            .update(cx, |editor, cx| editor.set_text(&text, window, cx));
    }

    /// The script under its title, with `switch` at the end of the title's
    /// line.
    fn render(&self, switch: Option<AnyElement>, cx: &gpui::App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .flex_1()
            .min_h(px(160.0))
            .gap_1()
            .child(
                h_flex()
                    .h(px(24.0))
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_semibold()
                            .text_color(theme::colors(cx).text_secondary)
                            .child(self.title),
                    )
                    .children(switch),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .overflow_hidden()
                    .child(self.editor.clone()),
            )
    }
}

/// The JavaScript or Python switch. A language with scripts that aren't
/// shown has a dot after its name.
fn language_switch<V: 'static>(
    id: &'static str,
    python: bool,
    marks: [bool; 2],
    cx: &mut Context<V>,
    on_pick: impl Fn(&mut V, bool, &mut Context<V>) + 'static,
) -> AnyElement {
    let label = |name: &str, marked: bool| -> SharedString {
        if marked {
            format!("{name} •").into()
        } else {
            name.to_owned().into()
        }
    };
    TabBar::new(id)
        .segmented()
        .xsmall()
        .selected_index(usize::from(python))
        .child(ui::tab().label(label("JavaScript", marks[0] && python)))
        .child(ui::tab().label(label("Python", marks[1] && !python)))
        .on_click(cx.listener(move |this, ix: &usize, _, cx| {
            on_pick(this, *ix == 1, cx);
            cx.notify();
        }))
        .into_any_element()
}

/// The scripts of a Script section, as [`ScriptsEditor::take_changed`]
/// reports them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptTexts {
    pub pre: Option<String>,
    pub post: Option<String>,
    pub python_pre: Option<String>,
    pub python_post: Option<String>,
}

/// The pre-request and post-response scripts.
pub struct ScriptsEditor {
    pre: Script,
    post: Script,
    /// The Python scripts, where the collection can hold them.
    python: Option<[Script; 2]>,
    /// Whether the Python scripts are shown.
    showing_python: bool,
}

impl EventEmitter<ScriptEditorEvent> for ScriptsEditor {}

impl ScriptsEditor {
    /// With `python`, the collection holds Python scripts too. With
    /// `place`, the editors help with Butter's API and the variables.
    pub fn new(
        texts: &ScriptTexts,
        python: bool,
        place: Option<&ScriptPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let python = python.then(|| {
            [
                Script::new(
                    "Before the request",
                    "Pre-request Python script",
                    Language::Python,
                    Phase::PreRequest,
                    texts.python_pre.as_deref(),
                    place,
                    window,
                    cx,
                ),
                Script::new(
                    "After the response",
                    "Post-response Python script",
                    Language::Python,
                    Phase::PostResponse,
                    texts.python_post.as_deref(),
                    place,
                    window,
                    cx,
                ),
            ]
        });
        let mut this = Self {
            pre: Script::new(
                "Before the request",
                "Pre-request script",
                Language::JavaScript,
                Phase::PreRequest,
                texts.pre.as_deref(),
                place,
                window,
                cx,
            ),
            post: Script::new(
                "After the response",
                "Post-response script",
                Language::JavaScript,
                Phase::PostResponse,
                texts.post.as_deref(),
                place,
                window,
                cx,
            ),
            python,
            showing_python: false,
        };
        this.show_what_is_there();
        this
    }

    /// Shows Python when only Python scripts are there.
    fn show_what_is_there(&mut self) {
        let [js, py] = self.marks();
        if js != py {
            self.showing_python = py;
        }
    }

    /// Whether there are JavaScript scripts, and Python ones.
    fn marks(&self) -> [bool; 2] {
        [
            self.pre.text.is_some() || self.post.text.is_some(),
            self.python
                .as_ref()
                .is_some_and(|[pre, post]| pre.text.is_some() || post.text.is_some()),
        ]
    }

    fn texts(&self) -> ScriptTexts {
        let python = |i: usize| self.python.as_ref().and_then(|p| p[i].text.clone());
        ScriptTexts {
            pre: self.pre.text.clone(),
            post: self.post.text.clone(),
            python_pre: python(0),
            python_post: python(1),
        }
    }

    /// The scripts after reading the editors. Returns `None` when none
    /// changed since last asked.
    pub fn take_changed(&mut self, cx: &gpui::App) -> Option<ScriptTexts> {
        let mut changed = self.pre.read(cx);
        changed |= self.post.read(cx);
        if let Some([pre, post]) = &mut self.python {
            changed |= pre.read(cx);
            changed |= post.read(cx);
        }
        changed.then(|| self.texts())
    }

    /// Shows new scripts. Not reported as an edit.
    pub fn set_scripts(
        &mut self,
        texts: &ScriptTexts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pre.set(texts.pre.as_deref(), window, cx);
        self.post.set(texts.post.as_deref(), window, cx);
        if let Some([pre, post]) = &mut self.python {
            pre.set(texts.python_pre.as_deref(), window, cx);
            post.set(texts.python_post.as_deref(), window, cx);
        }
        cx.notify();
    }

    /// Puts the caret on `line` of the pre-request script, or of the
    /// post-response one, in JavaScript or Python.
    pub fn go_to(
        &mut self,
        post: bool,
        python: bool,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.showing_python = python && self.python.is_some();
        let script = if let (Some([pre, post_py]), true) = (&self.python, python) {
            if post { post_py } else { pre }
        } else if post {
            &self.post
        } else {
            &self.pre
        };
        script
            .editor
            .update(cx, |editor, cx| editor.go_to_line(line, window, cx));
        cx.notify();
    }

    /// Every editor: pre-request and post-response, then the Python ones.
    pub fn editors(&self) -> Vec<Entity<CodeEditor>> {
        let mut out = vec![self.pre.editor.clone(), self.post.editor.clone()];
        if let Some([pre, post]) = &self.python {
            out.extend([pre.editor.clone(), post.editor.clone()]);
        }
        out
    }

    #[cfg(test)]
    pub fn show_python(&mut self, python: bool, cx: &mut Context<Self>) {
        self.showing_python = python && self.python.is_some();
        cx.notify();
    }
}

impl Render for ScriptsEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let switch = self.python.is_some().then(|| {
            language_switch(
                "script-language",
                self.showing_python,
                self.marks(),
                cx,
                |this: &mut Self, python, _| {
                    this.showing_python = python;
                },
            )
        });
        let (pre, post) = match (&self.python, self.showing_python) {
            (Some([pre, post]), true) => (pre, post),
            _ => (&self.pre, &self.post),
        };
        v_flex()
            .size_full()
            .px_3()
            .pb_3()
            .gap_3()
            .child(pre.render(switch, cx))
            .child(post.render(None, cx))
    }
}

/// What a Tests section edits, as reported by [`TestsEditor::take_changed`].
pub struct TestsChange {
    /// The assertions, when the section has them.
    pub assertions: Option<Vec<KeyValue>>,
    pub tests: Option<String>,
    pub python: Option<String>,
}

/// The assertions (for a request) and the test script.
pub struct TestsEditor {
    assertions: Option<(Entity<KvTable>, Vec<KeyValue>, Subscription)>,
    tests: Script,
    /// The Python test script, where the collection can hold one.
    python: Option<Script>,
    showing_python: bool,
}

impl EventEmitter<ScriptEditorEvent> for TestsEditor {}

impl TestsEditor {
    /// With `assertions`, the section has an assertions table above the
    /// script: folders and collections have none. With `python`, the
    /// collection holds Python scripts too, such as `python_tests`. With
    /// `place`, the editors help with Butter's API and the variables.
    #[allow(clippy::too_many_arguments, reason = "each part of the section")]
    pub fn new(
        id: &'static str,
        assertions: Option<&[KeyValue]>,
        tests: Option<&str>,
        python: bool,
        python_tests: Option<&str>,
        place: Option<&ScriptPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let assertions = assertions.map(|pairs| {
            let options = Options::new(Shape::Free, ["res.status", "value"]).operators();
            let table = cx.new(|cx| {
                let mut table = KvTable::new(id, options, pairs, window, cx);
                table.set_title("Assertions");
                table
            });
            let subscription = cx.subscribe(&table, |_, _, KvTableEvent::Changed, cx| {
                cx.emit(ScriptEditorEvent::Changed);
            });
            (table, pairs.to_vec(), subscription)
        });
        let tests = Script::new(
            "Test script",
            "Test script",
            Language::JavaScript,
            Phase::Tests,
            tests,
            place,
            window,
            cx,
        );
        let python = python.then(|| {
            Script::new(
                "Test script",
                "Python test script",
                Language::Python,
                Phase::Tests,
                python_tests,
                place,
                window,
                cx,
            )
        });
        let showing_python =
            tests.text.is_none() && python.as_ref().is_some_and(|p| p.text.is_some());
        Self {
            assertions,
            tests,
            python,
            showing_python,
        }
    }

    /// What changed since last asked: `None` when nothing did.
    pub fn take_changed(&mut self, cx: &gpui::App) -> Option<TestsChange> {
        let mut changed = self.tests.read(cx);
        if let Some(python) = &mut self.python {
            changed |= python.read(cx);
        }
        let assertions = self.assertions.as_mut().map(|(table, last, _)| {
            let pairs = table.read(cx).pairs();
            if pairs != last.as_slice() {
                *last = pairs.to_vec();
                changed = true;
            }
            last.clone()
        });
        changed.then(|| TestsChange {
            assertions,
            tests: self.tests.text.clone(),
            python: self.python.as_ref().and_then(|p| p.text.clone()),
        })
    }

    /// Shows new assertions and test scripts. Not reported as an edit.
    pub fn set_tests(
        &mut self,
        assertions: &[KeyValue],
        tests: Option<&str>,
        python: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((table, last, _)) = &mut self.assertions {
            *last = assertions.to_vec();
            table.update(cx, |table, cx| table.set_pairs(assertions, window, cx));
        }
        self.tests.set(tests, window, cx);
        if let Some(script) = &mut self.python {
            script.set(python, window, cx);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn table(&self) -> Option<Entity<KvTable>> {
        self.assertions.as_ref().map(|(table, ..)| table.clone())
    }

    /// Puts the caret on `line` of the test script, in JavaScript or Python.
    pub fn go_to_line(
        &mut self,
        python: bool,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.showing_python = python && self.python.is_some();
        let script = self
            .python
            .as_ref()
            .filter(|_| python)
            .unwrap_or(&self.tests);
        script
            .editor
            .update(cx, |editor, cx| editor.go_to_line(line, window, cx));
        cx.notify();
    }

    /// Puts the caret in assertion `row`, from 1.
    pub fn go_to_assertion(&self, row: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((table, ..)) = &self.assertions {
            let ix = usize::try_from(row.saturating_sub(1)).unwrap_or(0);
            table.update(cx, |table, cx| table.focus_row(ix, window, cx));
        }
    }

    /// The test script's editors: JavaScript, then Python.
    pub fn editors(&self) -> Vec<Entity<CodeEditor>> {
        let mut out = vec![self.tests.editor.clone()];
        out.extend(self.python.as_ref().map(|p| p.editor.clone()));
        out
    }
}

impl Render for TestsEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let marks = [
            self.tests.text.is_some(),
            self.python.as_ref().is_some_and(|p| p.text.is_some()),
        ];
        let switch = self.python.is_some().then(|| {
            language_switch(
                "tests-language",
                self.showing_python,
                marks,
                cx,
                |this: &mut Self, python, _| {
                    this.showing_python = python;
                },
            )
        });
        let script = match (&self.python, self.showing_python) {
            (Some(python), true) => python,
            _ => &self.tests,
        };
        v_flex()
            .size_full()
            .px_3()
            .pb_3()
            .gap_4()
            .when_some(self.assertions.as_ref(), |d, (table, ..)| {
                d.child(table.clone())
            })
            .child(script.render(switch, cx))
    }
}
