//! The mock server of the open collection: whether it runs, what it
//! answers with, and the requests it got. Its tab is
//! [`crate::mock_view::MockView`].
//!
//! It stops when the collection is closed, and is off when Butter starts.

use std::collections::{BTreeMap, VecDeque};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use butter_core::collection::Collection;
use butter_core::local::MockSettings;
use butter_core::mock::server::{self, Exchange, Server, Settings};
use butter_core::mock::{Choice, Detour, Mock};
use gpui::{AppContext as _, Context, Entity, EventEmitter, Subscription, Task};
use tokio::task::JoinHandle;

use crate::engine;
use crate::session::{Session, SessionEvent};
use crate::toast::{self, Toast};

/// The most requests kept, the oldest forgotten first.
const MOST: usize = 500;

/// What the notification offers once it runs.
const SEND_HERE: &str = "send-to-mock-server";

/// Why it isn't running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Another program has the port, and which is the next free one.
    Busy {
        port: u16,
        next: Option<u16>,
    },
    Other(String),
}

pub enum MockServerEvent {
    /// Requests should go to it, but it can't run: [`MockServer::problem`]
    /// says why.
    CannotSend,
}

/// A request that came.
pub struct Received {
    /// Counts them, so that one is known by it.
    pub id: u64,
    pub exchange: Exchange,
}

enum State {
    Stopped,
    /// Dropping its task calls it off.
    Starting {
        _task: Task<()>,
    },
    Running(Running),
}

struct Running {
    /// What its settings were when it started.
    settings: MockSettings,
    address: SocketAddr,
    /// The address for other devices, when it is open to them.
    shared: Option<String>,
    server: JoinHandle<()>,
    _log: Task<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.server.abort();
    }
}

pub struct MockServer {
    collection: Arc<Collection>,
    session: Entity<Session>,
    state: State,
    problem: Option<Problem>,
    /// What it answers with; `None` until it was read.
    mock: Option<Arc<Mock>>,
    reading: Task<()>,
    /// What the running server uses, which can change meanwhile.
    live: Arc<Settings>,
    /// The newest first.
    received: VecDeque<Received>,
    next_id: u64,
    /// Whether Butter's own requests go to it, once it runs.
    sending: bool,
    _subscription: Subscription,
}

impl EventEmitter<MockServerEvent> for MockServer {}

impl MockServer {
    pub fn new(
        collection: Arc<Collection>,
        session: Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Self {
        // An API spec outside the collection isn't watched, but is looked
        // for again now and then.
        let subscription = cx.subscribe(&session, |this, _, event, cx| {
            if matches!(event, SessionEvent::SpecsRead) && this.mock.is_some() {
                this.read(cx);
            }
        });
        Self {
            collection,
            session,
            state: State::Stopped,
            problem: None,
            mock: None,
            reading: Task::ready(()),
            live: Arc::default(),
            received: VecDeque::new(),
            next_id: 0,
            sending: false,
            _subscription: subscription,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self.state, State::Running(_))
    }

    /// Whether it runs or is about to.
    pub fn is_on(&self) -> bool {
        !matches!(self.state, State::Stopped)
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }

    pub fn collection(&self) -> &Arc<Collection> {
        &self.collection
    }

    pub fn mock(&self) -> Option<&Arc<Mock>> {
        self.mock.as_ref()
    }

    /// The requests it got, the newest first.
    pub fn received(&self) -> &VecDeque<Received> {
        &self.received
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.received.clear();
        cx.notify();
    }

    /// The address to give to an app: the one it has, or would have.
    pub fn url(&self, cx: &gpui::App) -> String {
        let (ip, port) = if let State::Running(running) = &self.state {
            (running.shared.as_deref(), running.address.port())
        } else {
            (None, self.session.read(cx).local().mock_server().port)
        };
        format!("http://{}:{port}", ip.unwrap_or("127.0.0.1"))
    }

    /// The collection as it is now on disk.
    pub fn set_collection(&mut self, collection: Arc<Collection>, cx: &mut Context<Self>) {
        self.collection = collection;
        if self.mock.is_some() || self.is_on() {
            self.read(cx);
        }
    }

    /// Reads what it answers with again, off the UI thread.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        let collection = Arc::clone(&self.collection);
        self.reading = cx.spawn(async move |this, cx| {
            let mock = cx
                .background_spawn(async move {
                    let specs = crate::api_spec::of(&collection, None);
                    Mock::of(&collection, &specs)
                })
                .await;
            this.update(cx, |this, cx| {
                let mut mock = mock;
                // As they are now, not when the reading started.
                mock.choose_all(&this.session.read(cx).local().mock_server().answers);
                let mock = Arc::new(mock);
                this.live.share_mock(Arc::clone(&mock));
                this.mock = Some(mock);
                cx.notify();
            })
            .ok();
        });
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.is_on() {
            return;
        }
        self.start_after(None, true, cx);
    }

    /// Whether the collection's own requests are sent to it from Butter.
    pub fn is_sent_to(&self) -> bool {
        self.sending
    }

    /// Sends the collection's own requests to it from Butter, starting it if
    /// need be, or to the real servers again.
    pub fn send_here(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.sending == on {
            return;
        }
        self.sending = on;
        toast::close_offer(SEND_HERE, cx);
        self.update_detour(cx);
        if on {
            self.start(cx);
        }
        cx.notify();
    }

    /// Tells the session where requests go. While the server starts they
    /// already go there, and never to a real one meanwhile.
    fn update_detour(&self, cx: &mut Context<Self>) {
        let detour = self.sending.then(|| {
            let port = match &self.state {
                State::Running(running) => running.address.port(),
                _ => self.session.read(cx).local().mock_server().port,
            };
            Detour::new(Arc::clone(&self.live), port)
        });
        self.session
            .update(cx, |session, cx| session.set_detour(detour, cx));
    }

    /// Sends requests to the real servers again, as it doesn't run any more,
    /// and says so.
    fn send_back(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.sending {
            return false;
        }
        self.send_here(false, cx);
        let environment = self.session.read(cx).environment().map(str::to_owned);
        let place = environment.unwrap_or_else(|| "the real API".to_owned());
        toast::show(Toast::info(format!("Requests go to {place} again")), cx);
        true
    }

    /// Says that it runs, and offers to send requests to it. At the bottom,
    /// as its address is at the top.
    fn say_started(cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let started = Toast::success("Mock server started")
            .action("Send my requests here", move |_, cx| {
                this.update(cx, |this, cx| this.send_here(true, cx)).ok();
            })
            .at_bottom()
            .offering(SEND_HERE);
        toast::show(started, cx);
    }

    /// Starts it once `earlier` has ended, so that its port is free, and says
    /// so if it should.
    fn start_after(&mut self, earlier: Option<JoinHandle<()>>, say: bool, cx: &mut Context<Self>) {
        self.problem = None;
        self.read(cx);
        let reading = std::mem::replace(&mut self.reading, Task::ready(()));
        let settings = self.session.read(cx).local().mock_server().clone();
        self.live.set_delay(delay(&settings));
        let address = settings.address();
        let task = cx.spawn(async move |this, cx| {
            // With no answers yet, its first requests would get none.
            reading.await;
            let bound = engine::spawn(async move {
                if let Some(earlier) = earlier {
                    // It was told to stop: this only waits for it.
                    let _ = earlier.await;
                }
                match Server::bind(address).await {
                    Ok(server) => Ok(server),
                    Err(err) if err.kind() == ErrorKind::AddrInUse => Err(Problem::Busy {
                        port: address.port(),
                        next: server::next_free(address).await,
                    }),
                    Err(err) => Err(Problem::Other(format!(
                        "Can’t use port {}: {err}",
                        address.port()
                    ))),
                }
            })
            .await
            .unwrap_or_else(|err| Err(Problem::Other(format!("The server didn’t start: {err}"))));
            this.update(cx, |this, cx| {
                match bound {
                    Ok(server) => {
                        this.run(server, settings, cx);
                        this.update_detour(cx);
                        if say && !this.sending {
                            Self::say_started(cx);
                        }
                    }
                    Err(problem) => {
                        this.problem = Some(problem);
                        this.state = State::Stopped;
                        if this.send_back(cx) {
                            cx.emit(MockServerEvent::CannotSend);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.state = State::Starting { _task: task };
        self.update_detour(cx);
        cx.notify();
    }

    fn run(&mut self, server: Server, settings: MockSettings, cx: &mut Context<Self>) {
        let address = server.address();
        let (tx, rx) = async_channel::unbounded();
        let live = Arc::clone(&self.live);
        let handle = engine::spawn(server.run(live, move |exchange| {
            let _ = tx.try_send(exchange);
        }));
        let log = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                // Those that came together are drawn together.
                let mut exchanges = vec![first];
                while let Ok(next) = rx.try_recv() {
                    exchanges.push(next);
                }
                let kept = this.update(cx, |this, cx| this.keep(exchanges, cx));
                if kept.is_err() {
                    break;
                }
            }
        });
        let shared = settings.lan.then(server::own_address).flatten();
        self.state = State::Running(Running {
            shared: shared.map(|ip| ip.to_string()),
            settings,
            address,
            server: handle,
            _log: log,
        });
    }

    fn keep(&mut self, exchanges: Vec<Exchange>, cx: &mut Context<Self>) {
        for exchange in exchanges {
            self.next_id += 1;
            self.received.push_front(Received {
                id: self.next_id,
                exchange,
            });
        }
        self.received.truncate(MOST);
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.state = State::Stopped;
        toast::close_offer(SEND_HERE, cx);
        self.send_back(cx);
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.is_on() {
            self.stop(cx);
        } else {
            self.start(cx);
        }
    }

    /// Always gives this answer for the route with this key, or the best match
    /// again.
    ///
    /// # Errors
    ///
    /// Returns why the choice couldn't be saved.
    pub fn choose(
        &mut self,
        route: String,
        choice: Option<Choice>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.change_answers(
            |answers| match choice {
                Some(choice) => drop(answers.insert(route, choice)),
                None => drop(answers.remove(&route)),
            },
            cx,
        )
    }

    /// Gives the best match for every request again.
    ///
    /// # Errors
    ///
    /// Returns why that couldn't be saved.
    pub fn reset(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_answers(BTreeMap::clear, cx)
    }

    fn change_answers(
        &mut self,
        change: impl FnOnce(&mut BTreeMap<String, Choice>),
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut settings = self.session.read(cx).local().mock_server().clone();
        change(&mut settings.answers);
        let answers = settings.answers.clone();
        self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_mock_server(settings), cx)
        })?;
        // The next request is answered so, without reading the files again.
        if let Some(mock) = &self.mock {
            let mut mock = Mock::clone(mock);
            mock.choose_all(&answers);
            let mock = Arc::new(mock);
            self.live.share_mock(Arc::clone(&mock));
            self.mock = Some(mock);
        }
        cx.notify();
        Ok(())
    }

    /// Changes how it runs, from now on. One that is running starts again
    /// when its address isn't the same any more.
    ///
    /// # Errors
    ///
    /// Returns why the settings couldn't be saved.
    pub fn configure(
        &mut self,
        change: impl FnOnce(&mut MockSettings),
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let before = self.session.read(cx).local().mock_server().clone();
        let mut settings = before.clone();
        change(&mut settings);
        if settings == before {
            return Ok(());
        }
        let (wait, address) = (delay(&settings), settings.address());
        self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_mock_server(settings), cx)
        })?;
        self.live.set_delay(wait);
        // It is about another port, or another reach.
        self.problem = None;
        match &mut self.state {
            State::Running(running) if running.settings.address() != address => {
                running.server.abort();
                let ended = std::mem::replace(&mut running.server, engine::spawn(async {}));
                self.start_after(Some(ended), false, cx);
            }
            State::Starting { .. } => self.start_after(None, false, cx),
            _ => {}
        }
        cx.notify();
        Ok(())
    }
}

fn delay(settings: &MockSettings) -> Duration {
    Duration::from_millis(settings.delay.into())
}
