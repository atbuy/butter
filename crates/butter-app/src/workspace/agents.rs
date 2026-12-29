//! What AI agents do and ask, shown in this window.

use butter_core::agent::live::{Ask, Did, Happened};
use butter_core::history::now_ms;
use gpui::{AppContext as _, Context, Entity, Window};

use super::{Follow, Screen, Workspace};
use crate::agent_view::{AgentViewEvent, Shown};
use crate::agents_bar::{AgentsBar, AgentsBarEvent};
use crate::session::Session;
use crate::settings_dialog::Section;

impl Workspace {
    pub(super) fn on_agents_event(
        &mut self,
        bar: &Entity<AgentsBar>,
        event: &AgentsBarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AgentsBarEvent::Show(happened) => self.show_happened(happened.clone(), window, cx),
            AgentsBarEvent::ShowAsk(ask) => self.show_ask(ask.clone(), cx),
            AgentsBarEvent::Asked => {
                // The bar has to be seen. The focus stays where it is, so
                // that nothing typed answers.
                self.sidebar_open = true;
                if !window.is_window_active() {
                    window.request_attention();
                }
                cx.notify();
            }
            AgentsBarEvent::Changed => {
                self.with_editor(cx, |editor, cx| editor.agents_changed(bar, cx));
                self.follow(bar, window, cx);
            }
            AgentsBarEvent::Permissions => self.show_agent_permissions(window, cx),
            AgentsBarEvent::UsualHeight => self.resize_agents(None, 0.0, cx),
            AgentsBarEvent::Connect => self.open_settings(Section::Agents, window, cx),
        }
    }

    pub(super) fn on_agent_view(
        &mut self,
        event: &AgentViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        let bar = open.agents.clone();
        match event {
            AgentViewEvent::Answer { id, yes } => {
                let ask = bar.read(cx).asks().iter().find(|ask| &ask.id == id);
                open.follow = ask.map(|ask| Follow {
                    agent: ask.agent.clone(),
                    path: ask.item.path.clone(),
                    since: now_ms(),
                });
                bar.update(cx, |bar, cx| bar.answer(id, *yes, cx));
            }
            AgentViewEvent::Undo(id) => bar.update(cx, |bar, cx| bar.undo(id, cx)),
            AgentViewEvent::OpenRequest(path) => {
                self.with_editor(cx, |editor, cx| editor.open(path, true, window, cx));
            }
            AgentViewEvent::Permissions => self.show_agent_permissions(window, cx),
        }
    }

    fn show_ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.with_editor(cx, |editor, cx| editor.open_agent(Shown::Ask(ask), cx));
    }

    /// Shows what came of the request just answered on its page.
    fn follow(&mut self, bar: &Entity<AgentsBar>, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        let Some(follow) = &open.follow else {
            return;
        };
        let came = bar
            .read(cx)
            .activity()
            .find(|a| {
                a.time >= follow.since && a.agent == follow.agent && a.item.path == follow.path
            })
            .cloned();
        if let Some(came) = came {
            open.follow = None;
            self.show_happened(came, window, cx);
        }
    }

    /// Shows what an agent did: a request it sent as the history has it, and
    /// anything else on a page of its own.
    fn show_happened(&mut self, happened: Happened, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let entry = match &happened.did {
            Did::Sent { entry, .. } => entry.clone(),
            _ => None,
        };
        let session = open.session.clone();
        let store = session.read(cx).history_store().cloned();
        let (Some(id), Some(store)) = (entry, store) else {
            self.with_editor(cx, |editor, cx| {
                editor.open_agent(Shown::Did(happened), cx);
            });
            return;
        };
        if has(&session, &id, cx) {
            self.with_editor(cx, |editor, cx| editor.open_history(&id, window, cx));
            return;
        }
        // Sent a moment ago, or removed from the history since.
        cx.spawn_in(window, async move |this, cx| {
            let list = cx.background_spawn(async move { store.list() }).await;
            this.update_in(cx, |this, window, cx| {
                session.update(cx, |session, cx| session.set_history(list, cx));
                let there = has(&session, &id, cx);
                this.with_editor(cx, |editor, cx| {
                    if there {
                        editor.open_history(&id, window, cx);
                    } else {
                        editor.open_agent(Shown::Did(happened), cx);
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn agents_bar(&self) -> Entity<AgentsBar> {
        match &self.screen {
            Screen::Collection(open) => open.agents.clone(),
            _ => panic!("no collection is open"),
        }
    }
}

/// Whether the history shown has the entry.
fn has(session: &Entity<Session>, id: &str, cx: &Context<Workspace>) -> bool {
    session.read(cx).history().iter().any(|s| s.id == id)
}
