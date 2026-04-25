use anyhow::Result;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tracing::{info, warn};

use crate::config::load_agents_md;
use crate::llm::{LlmBackend, LlmClient, Message, StreamEvent};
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
    client: Arc<dyn LlmBackend>,
    session: Arc<Mutex<Session>>,
    working_dir: PathBuf,
    tools: Vec<crate::llm::Tool>,
}

impl Agent {
    pub fn new(client: LlmClient, session: Session, working_dir: PathBuf) -> Self {
        Self::new_with_backend(Arc::new(client), session, working_dir)
    }

    pub fn new_with_backend(client: Arc<dyn LlmBackend>, session: Session, working_dir: PathBuf) -> Self {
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
            let mut chars = user_message.chars();
            let title: String = chars.by_ref().take(50).collect();
            let title = if chars.next().is_some() {
                format!("{title}...")
            } else {
                title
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
        self.client.set_model(model.into());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{FunctionCall, Message, StreamEvent, ToolCall};
    use crate::session::with_temp_session_dir_async;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use tempfile::TempDir;

    struct MockLlm {
        events: Mutex<Vec<Vec<StreamEvent>>>,
        call_count: AtomicUsize,
    }

    impl MockLlm {
        fn new(events: Vec<Vec<StreamEvent>>) -> Self {
            Self {
                events: Mutex::new(events),
                call_count: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait::async_trait]
    impl LlmBackend for MockLlm {
        async fn stream(
            &self,
            _messages: &[Message],
            _tools: &[crate::llm::Tool],
        ) -> Result<tokio::sync::mpsc::Receiver<StreamEvent>> {
            let idx = self.call_count.fetch_add(1, Ordering::SeqCst);
            let events = self.events.lock().unwrap().get(idx).cloned().unwrap_or_default();
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            tokio::spawn(async move {
                for ev in events {
                    let _ = tx.send(ev).await;
                }
            });
            Ok(rx)
        }

        fn base_url(&self) -> &str {
            "mock://test"
        }

        fn model_name(&self) -> String {
            "mock-model".into()
        }

        fn set_model(&self, _model: String) {}
    }

    #[tokio::test]
    async fn test_agent_simple_text_response() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            let mock = Arc::new(MockLlm::new(vec![vec![
                StreamEvent::TextDelta { content: "hello".into() },
                StreamEvent::Usage { prompt_tokens: 1, completion_tokens: 1 },
                StreamEvent::Done,
            ]]));
            let agent = Agent::new_with_backend(mock, Session::new("/tmp"), tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("hi".into(), tx).await.unwrap();

            let mut texts = Vec::new();
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::Text { content } => texts.push(content),
                    AgentEvent::TurnDone => break,
                    _ => {}
                }
            }
            assert_eq!(texts.join(""), "hello");
        }).await;
    }

    #[tokio::test]
    async fn test_agent_tool_call_and_result() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            fs::write(tmp.path().join("test.txt"), "old content").unwrap();

            let mock = Arc::new(MockLlm::new(vec![
                // First turn: tool call
                vec![
                    StreamEvent::ToolCallDelta {
                        tool_call: ToolCall {
                            id: Some("call_1".into()),
                            call_type: Some("function".into()),
                            function: Some(FunctionCall {
                                name: Some("read".into()),
                                arguments: format!(
                                    "{{\"path\": \"{}\"}}",
                                    tmp.path().join("test.txt").display()
                                ),
                            }),
                            index: Some(0),
                        },
                    },
                    StreamEvent::Done,
                ],
                // Second turn: text response after tool result
                vec![
                    StreamEvent::TextDelta { content: "done".into() },
                    StreamEvent::Done,
                ],
            ]));

            let agent = Agent::new_with_backend(mock, Session::new("/tmp"), tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("read file".into(), tx).await.unwrap();

            let mut saw_tool_call = false;
            let mut saw_tool_result = false;
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::ToolCall { name, .. } if name == "read" => saw_tool_call = true,
                    AgentEvent::ToolResult { name, output, .. } if name == "read" => {
                        saw_tool_result = true;
                        assert!(output.contains("old content"));
                    }
                    AgentEvent::TurnDone => break,
                    _ => {}
                }
            }
            assert!(saw_tool_call, "should have seen tool call");
            assert!(saw_tool_result, "should have seen tool result");
        }).await;
    }

    #[tokio::test]
    async fn test_agent_max_turns() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            // Create many turns that would loop forever without the limit
            let mut turns = Vec::new();
            for _ in 0..30 {
                turns.push(vec![
                    StreamEvent::ToolCallDelta {
                        tool_call: ToolCall {
                            id: Some("call_1".into()),
                            call_type: Some("function".into()),
                            function: Some(FunctionCall {
                                name: Some("ls".into()),
                                arguments: "{}".into(),
                            }),
                            index: Some(0),
                        },
                    },
                    StreamEvent::Done,
                ]);
            }

            let mock = Arc::new(MockLlm::new(turns));
            let agent = Agent::new_with_backend(mock, Session::new("/tmp"), tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("loop".into(), tx).await.unwrap();

            let mut saw_error = false;
            while let Some(ev) = rx.recv().await {
                if let AgentEvent::Error { message } = ev {
                    if message.contains("maximum turn limit") {
                        saw_error = true;
                        break;
                    }
                }
            }
            assert!(saw_error, "should have hit max turn limit");
        }).await;
    }

    #[tokio::test]
    async fn test_agent_session_saves_messages() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            let mock = Arc::new(MockLlm::new(vec![vec![
                StreamEvent::TextDelta { content: "response".into() },
                StreamEvent::Done,
            ]]));

            let session = Session::new("/tmp");
            let session_id = session.id.clone();
            let agent = Agent::new_with_backend(mock, session, tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("hello".into(), tx).await.unwrap();

            // Drain all events
            while let Some(ev) = rx.recv().await {
                if matches!(ev, AgentEvent::TurnDone | AgentEvent::Error { .. }) {
                    break;
                }
            }

            // Check session was saved with messages
            let saved = Session::load(&session_id).unwrap();
            assert!(saved.messages.iter().any(|m| m.role == "user"));
            assert!(saved.messages.iter().any(|m| m.role == "assistant"));
        }).await;
    }

    #[tokio::test]
    async fn test_agent_sets_title() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            let mock = Arc::new(MockLlm::new(vec![vec![
                StreamEvent::TextDelta { content: "ok".into() },
                StreamEvent::Done,
            ]]));

            let session = Session::new("/tmp");
            let session_id = session.id.clone();
            let agent = Agent::new_with_backend(mock, session, tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("my test prompt".into(), tx).await.unwrap();

            while let Some(ev) = rx.recv().await {
                if matches!(ev, AgentEvent::TurnDone | AgentEvent::Error { .. }) {
                    break;
                }
            }

            let saved = Session::load(&session_id).unwrap();
            assert_eq!(saved.title, Some("my test prompt".into()));
        }).await;
    }

    #[tokio::test]
    async fn test_agent_stream_error() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            let mock = Arc::new(MockLlm::new(vec![vec![
                StreamEvent::Error {
                    message: "network failure".into(),
                },
            ]]));

            let agent = Agent::new_with_backend(mock, Session::new("/tmp"), tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("test".into(), tx).await.unwrap();

            let mut saw_error = false;
            while let Some(ev) = rx.recv().await {
                if let AgentEvent::Error { message } = ev {
                    assert!(message.contains("network failure"));
                    saw_error = true;
                    break;
                }
            }
            assert!(saw_error);
        }).await;
    }

    #[tokio::test]
    async fn test_agent_empty_response_becomes_no_response() {
        with_temp_session_dir_async(|| async {
            let tmp = TempDir::new().unwrap();
            let mock = Arc::new(MockLlm::new(vec![vec![
                StreamEvent::TextDelta { content: "   ".into() },
                StreamEvent::Done,
            ]]));

            let session = Session::new("/tmp");
            let session_id = session.id.clone();
            let agent = Agent::new_with_backend(mock, session, tmp.path().into());
            let (tx, mut rx) = mpsc::channel(64);
            agent.run("test".into(), tx).await.unwrap();

            while let Some(ev) = rx.recv().await {
                if let AgentEvent::TurnDone = ev {
                    break;
                }
            }

            let saved = Session::load(&session_id).unwrap();
            let assistant_msg = saved.messages.iter().find(|m| m.role == "assistant").unwrap();
            assert_eq!(assistant_msg.content, Some("(no response)".into()));
        }).await;
    }

    use std::fs;
}
