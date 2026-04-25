use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tracing::{info, warn};

use crate::config::load_agents_md;
use crate::llm::{LlmClient, Message, StreamEvent};
use crate::session::Session;
use crate::tools::{build_tool_definitions, execute_tool_call};

/// Events emitted by the agent loop.
#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// The agent is thinking / streaming text.
    Text { content: String },
    /// A tool call was made.
    ToolCall { name: String, arguments: String },
    /// Tool result returned.
    ToolResult {
        name: String,
        output: String,
        is_error: bool,
    },
    /// Token usage update.
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
    },
    /// The turn finished.
    TurnDone,
    /// Fatal error.
    Error { message: String },
}

/// The agent orchestrates the LLM loop.
pub struct Agent {
    client: LlmClient,
    session: Arc<Mutex<Session>>,
    working_dir: PathBuf,
    tools: Vec<crate::llm::Tool>,
}

impl Agent {
    pub fn new(client: LlmClient, session: Session, working_dir: PathBuf) -> Self {
        Self {
            client,
            session: Arc::new(Mutex::new(session)),
            working_dir,
            tools: build_tool_definitions(),
        }
    }

    pub async fn run(
        &self,
        user_message: String,
        events_tx: mpsc::Sender<AgentEvent>,
    ) -> Result<()> {
        info!("agent run started for message: {}", user_message.chars().take(50).collect::<String>());
        let mut session = self.session.lock().await;

        // Inject system prompt once
        if session.messages.is_empty() {
            let agents_md = load_agents_md(&self.working_dir);
            let system_prompt = build_system_prompt(&agents_md);
            session.messages.push(Message::system(system_prompt));
        }

        if session.title.is_none() {
            let title = if user_message.len() > 50 {
                format!("{}...", &user_message[..50])
            } else {
                user_message.clone()
            };
            session.title = Some(title);
        }
        session.messages.push(Message::user(user_message));
        let _ = session.save();
        drop(session);

        // Agent loop
        let mut turn_count = 0;
        const MAX_TURNS: usize = 25;
        loop {
            turn_count += 1;
            if turn_count > MAX_TURNS {
                let _ = events_tx
                    .send(AgentEvent::Error {
                        message: format!(
                            "Reached maximum turn limit ({MAX_TURNS}) — stopping to prevent infinite loop."
                        ),
                    })
                    .await;
                break;
            }

            let messages: Vec<Message>;
            {
                let s = self.session.lock().await;
                messages = s.messages.clone();
            }

            let mut stream = match self.client.stream(&messages, &self.tools).await {
                Ok(s) => {
                    info!("LLM stream opened successfully");
                    s
                }
                Err(e) => {
                    warn!("LLM stream failed: {}", e);
                    let msg = format!(
                        "LLM request failed: {e}\nEndpoint: {}\nMake sure the LLM server is running (e.g., cd ../routage && cargo run).",
                        self.client.base_url()
                    );
                    let _ = events_tx.send(AgentEvent::Error { message: msg }).await;
                    return Ok(());
                }
            };
            let mut full_content = String::new();
            let mut pending_tool_calls: Vec<crate::llm::ToolCall> = Vec::new();

            while let Some(event) = stream.recv().await {
                match event {
                    StreamEvent::TextDelta { content } => {
                        full_content.push_str(&content);
                        let _ = events_tx.send(AgentEvent::Text { content }).await;
                    }
                    StreamEvent::Usage {
                        prompt_tokens,
                        completion_tokens,
                    } => {
                        {
                            let mut s = self.session.lock().await;
                            s.total_prompt_tokens += prompt_tokens;
                            s.total_completion_tokens += completion_tokens;
                            let _ = s.save();
                        }
                        let _ = events_tx
                            .send(AgentEvent::Usage {
                                prompt_tokens,
                                completion_tokens,
                            })
                            .await;
                    }
                    StreamEvent::ToolCallDelta { tool_call } => {
                        let idx = tool_call.index.unwrap_or(0);
                        if pending_tool_calls.len() <= idx {
                            pending_tool_calls.resize_with(idx + 1, Default::default);
                        }
                        let slot = &mut pending_tool_calls[idx];
                        if let Some(id) = tool_call.id {
                            slot.id = Some(id);
                        }
                        if let Some(call_type) = tool_call.call_type {
                            slot.call_type = Some(call_type);
                        }
                        if let Some(func_delta) = tool_call.function {
                            let func = slot.function.get_or_insert_with(Default::default);
                            if let Some(name) = func_delta.name {
                                func.name = Some(name);
                            }
                            func.arguments.push_str(&func_delta.arguments);
                        }
                    }
                    StreamEvent::Error { message } => {
                        warn!("LLM stream error: {}", message);
                        let _ = events_tx.send(AgentEvent::Error { message }).await;
                        return Ok(());
                    }
                    StreamEvent::Done => break,
                }
            }

            // Ensure we have some content text
            let full_content = if full_content.trim().is_empty() {
                "(no response)".to_string()
            } else {
                full_content
            };

            // Build assistant message
            let assistant_msg = if pending_tool_calls.is_empty() {
                Message::assistant(full_content)
            } else {
                Message {
                    role: "assistant".into(),
                    content: Some(full_content),
                    tool_calls: Some(pending_tool_calls.clone()),
                    tool_call_id: None,
                    tool_name: None,
                    images: Vec::new(),
                }
            };

            {
                let mut s = self.session.lock().await;
                s.messages.push(assistant_msg);
                let _ = s.save();
            }

            if pending_tool_calls.is_empty() {
                info!("agent turn done");
                let _ = events_tx.send(AgentEvent::TurnDone).await;
                break;
            }

            // Execute tools
            for tc in &pending_tool_calls {
                let name = tc
                    .function
                    .as_ref()
                    .and_then(|f| f.name.clone())
                    .unwrap_or_default();
                let args = tc
                    .function
                    .as_ref()
                    .map(|f| f.arguments.clone())
                    .unwrap_or_default();
                let _ = events_tx
                    .send(AgentEvent::ToolCall {
                        name: name.clone(),
                        arguments: args.clone(),
                    })
                    .await;

                let result = execute_tool_call(&self.working_dir, tc).await;
                let (output, is_error) = match result {
                    Ok(res) => (res.output, res.is_error),
                    Err(e) => (format!("Error: {e}"), true),
                };

                let _ = events_tx
                    .send(AgentEvent::ToolResult {
                        name: name.clone(),
                        output: output.clone(),
                        is_error,
                    })
                    .await;

                let tool_msg = Message::tool(
                    tc.id.clone().unwrap_or_else(|| "call_0".to_string()),
                    output,
                );
                {
                    let mut s = self.session.lock().await;
                    s.messages.push(tool_msg);
                    let _ = s.save();
                }
            }
        }

        Ok(())
    }

    #[allow(dead_code)]
    pub fn session_clone(&self) -> Arc<Mutex<Session>> {
        self.session.clone()
    }

    pub fn set_model(&self, model: impl Into<String>) {
        self.client.set_model(model);
    }

    pub fn endpoint(&self) -> &str {
        self.client.base_url()
    }

    pub fn model_name(&self) -> String {
        self.client.model_name()
    }
}

fn build_system_prompt(agents_md: &str) -> String {
    let mut prompt = r#"You are an expert coding assistant. You help users with coding tasks by reading files, executing commands, editing code, and writing new files.

Available tools:
- read: Read file contents
- write: Create or overwrite files
- edit: Make surgical edits to files (old text must match exactly)
- bash: Execute bash commands
- grep: Search for patterns in files
- find: Find files matching a glob pattern
- ls: List directory contents

Guidelines:
- Use ls, grep, and find to explore the codebase
- Use read to examine files before editing
- Use edit for precise changes (old text must match exactly)
- Use write only for new files or complete rewrites
- When summarizing your actions, output plain text directly - do NOT use cat or bash to display what you did
- Be concise in your responses
- Show file paths clearly when working with files
"#.to_string();

    if !agents_md.is_empty() {
        prompt.push_str("\nDocumentation:\n");
        prompt.push_str(agents_md);
    }

    prompt
}
