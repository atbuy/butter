//! `butter mcp`: the server AI agents reach Butter through, speaking the
//! Model Context Protocol over standard input and output.
//!
//! Standard output carries the protocol only. What a tool does is in
//! [`work`], which knows nothing of the protocol; every answer has its
//! secrets hidden there, and everything sent goes through a
//! [`butter_core::agent::Grant`].

pub mod setup;
mod tools;
mod work;

use std::io::IsTerminal as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use butter_core::agent::connect::agent_name;
use butter_core::agent::{Agents, Refusal};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ProgressNotificationParam, ServerCapabilities,
    ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};
use tokio::sync::mpsc;

use crate::{Outcome, report};
use work::{Butter, Call};

/// Serves until the agent goes away. Collections are looked for in `dir`.
pub fn serve(dir: &Path) -> Outcome {
    let started = butter_core::agent::file()
        .ok_or_else(|| "there is no home folder to read the permissions from".to_owned())
        .and_then(|file| match Agents::for_agent(&file) {
            // They can be let go on while the agent runs.
            Ok(_) | Err(Refusal::Stopped) => Ok(file),
            Err(Refusal::TurnedOff) => Err("AI agents are turned off.\n       \
                 Turn them on in Butter: Settings, Agents."
                .to_owned()),
            Err(why) => Err(why.to_string()),
        })
        .and_then(|file| {
            let dir = std::fs::canonicalize(dir)
                .map_err(|err| format!("`{}` can't be opened: {err}", dir.display()))?;
            Ok(Butter::new(file, dir))
        });
    let butter = match started {
        Ok(butter) => butter,
        Err(why) => {
            report::usage_error(&why);
            return Outcome::Usage;
        }
    };
    if std::io::stdin().is_terminal() {
        report::usage_error(
            "AI agents start this command themselves.\n       \
             To add it to an agent, run `butter mcp setup`.",
        );
        return Outcome::Usage;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the async runtime starts");
    let served = runtime.block_on(async {
        let server = Server {
            butter: Arc::new(butter),
        };
        let running = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|err| err.to_string())?;
        running.waiting().await.map_err(|err| err.to_string())
    });
    // Work still going on stops with the process.
    runtime.shutdown_background();
    match served {
        Ok(_) => Outcome::Passed,
        Err(why) => {
            report::usage_error(&format!("the agent can't be served: {why}"));
            Outcome::Usage
        }
    }
}

/// How often a call looks at whether agents may go on.
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// What a call has to say while it works.
enum Told {
    /// So many requests of so many are done.
    Done(f64, f64),
    /// The user is being asked.
    Waiting,
}

struct Server {
    butter: Arc<Butter>,
}

/// Stops the work when the agent cancels it, or goes away.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("butter", butter_core::VERSION).with_title("Butter"),
            )
            .with_instructions(tools::INSTRUCTIONS)
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools::all().into_iter().find(|tool| tool.name == name)
    }

    fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> impl Future<Output = Result<ListToolsResult, ErrorData>> + Send {
        std::future::ready(Ok(ListToolsResult::with_all_items(tools::all())))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let cancel = Arc::new(AtomicBool::new(false));
        let _stop = StopOnDrop(cancel.clone());
        let (tell, mut told) = mpsc::unbounded_channel();
        let waiting = tell.clone();
        let client = context.client_info();
        let call = Call {
            cancel: cancel.clone(),
            progress: Box::new(move |done, total| {
                let _ = tell.send(Told::Done(done, total));
            }),
            waiting: Box::new(move || {
                let _ = waiting.send(Told::Waiting);
            }),
            agent: client.map_or_else(
                || agent_name("", None),
                |client| agent_name(&client.name, client.title.as_deref()),
            ),
        };
        let butter = self.butter.clone();
        // Scripts block, and so does the keyring.
        let mut work = tokio::task::spawn_blocking(move || {
            let arguments = request.arguments.unwrap_or_default();
            butter.call(&request.name, arguments, &call)
        });
        let token = context.meta.get_progress_token();
        let mut look = tokio::time::interval(LOOK_EVERY);
        let mut so_far = 0.0;
        let answer = loop {
            tokio::select! {
                Some(told) = told.recv() => {
                    // An agent that asked to hear of it waits longer.
                    if let Some(token) = &token {
                        let progress = |done| ProgressNotificationParam::new(token.clone(), done);
                        let progress = match told {
                            Told::Done(done, total) => {
                                so_far = done;
                                progress(done).with_total(total)
                            }
                            Told::Waiting => {
                                // It has to grow each time.
                                so_far += 0.01;
                                progress(so_far)
                                    .with_message("Waiting for the user's answer in Butter")
                            }
                        };
                        let _ = context.peer.notify_progress(progress).await;
                    }
                }
                answer = &mut work => break answer,
                // Stopping agents in the app stops what they are doing.
                _ = look.tick() => {
                    if !self.butter.goes_on() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
                () = context.ct.cancelled() => {
                    return Err(ErrorData::internal_error("cancelled", None));
                }
            }
        };
        let answer = answer.unwrap_or_else(|_| {
            Err("Butter ran into a problem of its own. Nothing more is known.".to_owned())
        });
        Ok(match answer {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(why) => CallToolResult::error(vec![ContentBlock::text(why)]),
        }
        .into())
    }
}
