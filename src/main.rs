mod agent;
mod cli;
mod config;
mod llm;
mod session;
mod slash;
mod tools;
mod tui;

use anyhow::{Context, Result};
use clap::Parser;
use crossterm::event::{Event, KeyCode, KeyModifiers};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::agent::{Agent, AgentEvent};
use crate::cli::Args;
use crate::config::{load_agents_md, Config, CLIPROXYAPI_URL, ROUTAGE_URL};
use crate::llm::LlmClient;
use crate::session::Session;
use crate::slash::SlashAction;
use crate::tui::{
    Component, Container, Editor, InputAction, MessageComponent, StatusComponent, Tui,
};

/// Result of probing the LLM backend.
pub struct BackendStatus {
    pub reachable: bool,
    pub suggestion: String,
}

/// Quick TCP probe to see if an LLM backend is listening.
async fn probe_backend(url: &str) -> BackendStatus {
    let parsed = match url.parse::<reqwest::Url>() {
        Ok(u) => u,
        Err(_) => {
            return BackendStatus {
                reachable: false,
                suggestion: format!("Invalid endpoint URL: {url}"),
            };
        }
    };
    let host = parsed.host_str().unwrap_or("localhost");
    let port = parsed.port().unwrap_or(80);

    let reachable = tokio::net::TcpStream::connect((host, port)).await.is_ok();

    if reachable {
        return BackendStatus {
            reachable: true,
            suggestion: String::new(),
        };
    }

    // Not reachable — build a helpful suggestion
    let is_cliproxy = url == CLIPROXYAPI_URL;
    let is_routage = url == ROUTAGE_URL;

    let mut suggestion = format!(
        "⚠️  Backend not reachable at {url}\n\n"
    );

    if is_cliproxy {
        suggestion.push_str(
            "To use cliproxyapi:\n\
             1. Run: cliproxyapi -kimi-login  (one-time OAuth setup)\n\
             2. Start: cliproxyapi\n\
             3. Restart flint\n\n\
             Or switch to routage:\n\
             cargo run -- --base-url http://localhost:8080/v1 --model kimi_k2_6"
        );
    } else if is_routage {
        suggestion.push_str(
            "To use routage:\n\
             1. cd ../routage && MOONSHOT_API_KEY=$MOONSHOT_API_KEY cargo run\n\
             2. Restart flint\n\n\
             Or switch to cliproxyapi:\n\
             cargo run -- --base-url http://localhost:8317/v1 --model kimi-k2.6"
        );
    } else {
        suggestion.push_str(
            "Make sure your LLM backend is running.\n\
             Known backends:\n\
             - cliproxyapi: http://localhost:8317/v1\n\
             - routage:     http://localhost:8080/v1"
        );
    }

    BackendStatus {
        reachable: false,
        suggestion,
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let env_filter = match tracing_subscriber::EnvFilter::try_from_default_env() {
        Ok(f) => f,
        Err(_) => tracing_subscriber::EnvFilter::new("flint=info"),
    };
    tracing_subscriber::fmt().with_env_filter(env_filter).init();

    let args = Args::parse();

    if args.version {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if args.list_sessions {
        let sessions = Session::list()?;
        if sessions.is_empty() {
            println!("No saved sessions.");
        } else {
            for s in sessions {
                let title = s.title.as_deref().unwrap_or("untitled");
                let tokens = if s.total_prompt_tokens > 0 || s.total_completion_tokens > 0 {
                    format!(
                        " (tokens: {}↑ {}↓)",
                        s.total_prompt_tokens, s.total_completion_tokens
                    )
                } else {
                    String::new()
                };
                let id_short = if s.id.len() >= 8 { &s.id[..8] } else { &s.id };
                println!("{}  {}  {}{}", id_short, s.created_at, title, tokens);
            }
        }
        return Ok(());
    }

    if args.print_system {
        let wd = args
            .working_dir
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let agents_md = load_agents_md(&wd);
        println!("{}", build_system_prompt(&agents_md));
        return Ok(());
    }

    if let Some(export_path) = args.export {
        let session = if let Some(id) = args.session {
            Session::load(&id).context("failed to load session")?
        } else {
            Session::latest()?.context("no session to export")?
        };
        let path = PathBuf::from(export_path);
        session.export_to_markdown(&path)?;
        println!("Exported session {} to {}", session.id, path.display());
        return Ok(());
    }

    let user_specified_url = args.base_url.is_some() || std::env::var("PI_BASE_URL").is_ok();
    let user_specified_model = args.model.is_some() || std::env::var("PI_MODEL").is_ok();

    let mut cfg = Config::from_args(
        args.base_url,
        args.api_key,
        args.model,
        args.working_dir.clone(),
    );
    let working_dir = cfg.working_dir.clone();

    let mut backend_status = probe_backend(&cfg.base_url).await;

    // Auto-fallback to the other known backend if the default isn't reachable
    // and the user didn't explicitly configure a URL.
    if !user_specified_url && !backend_status.reachable {
        let (fallback_url, fallback_model) = if cfg.base_url == CLIPROXYAPI_URL {
            (ROUTAGE_URL, "kimi_k2_6")
        } else if cfg.base_url == ROUTAGE_URL {
            (CLIPROXYAPI_URL, "kimi-k2.6")
        } else {
            ("", "")
        };

        if !fallback_url.is_empty() {
            let fallback_status = probe_backend(fallback_url).await;
            if fallback_status.reachable {
                info!(
                    "Backend {} not reachable, auto-switching to {}",
                    cfg.base_url, fallback_url
                );
                cfg.base_url = fallback_url.to_string();
                if !user_specified_model {
                    cfg.model = fallback_model.to_string();
                }
                backend_status = fallback_status;
            }
        }
    }

    let session = if let Some(id) = args.session {
        Session::load(&id).context("failed to load session")?
    } else if args.continue_session {
        Session::latest()?
            .unwrap_or_else(|| Session::new(working_dir.to_string_lossy().to_string()))
    } else {
        Session::new(working_dir.to_string_lossy().to_string())
    };

    info!("using endpoint: {}, model: {}", cfg.base_url, cfg.model);

    let client = LlmClient::new(&cfg.base_url, cfg.api_key, cfg.model);
    let agent = Arc::new(Agent::new(client, session, working_dir.clone()));

    if let Some(prompt) = args.prompt {
        run_headless(agent, prompt).await?;
    } else {
        run_interactive(agent, working_dir, backend_status).await?;
    }

    Ok(())
}

async fn run_headless(agent: Arc<Agent>, prompt: String) -> Result<()> {
    let (tx, mut rx) = mpsc::channel(64);
    let agent_clone = agent.clone();
    tokio::spawn(async move {
        let _ = agent_clone.run(prompt, tx).await;
    });

    while let Some(event) = rx.recv().await {
        match event {
            AgentEvent::Text { content } => {
                print!("{content}");
                let _ = std::io::stdout().flush();
            }
            AgentEvent::ToolCall { name, arguments } => {
                println!("\n[tool: {name}({arguments})]");
            }
            AgentEvent::ToolResult {
                name,
                output,
                is_error,
            } => {
                let status = if is_error { "ERROR" } else { "OK" };
                println!("[tool result: {name} - {status}]\n{output}");
            }
            AgentEvent::Usage {
                prompt_tokens,
                completion_tokens,
            } => {
                eprintln!(
                    "[tokens: prompt={prompt_tokens}, completion={completion_tokens}]"
                );
            }
            AgentEvent::TurnDone => break,
            AgentEvent::Error { message } => {
                eprintln!("\nError: {message}");
                break;
            }
        }
    }
    println!();
    Ok(())
}

async fn run_interactive(
    agent: Arc<Agent>,
    working_dir: PathBuf,
    backend_status: BackendStatus,
) -> Result<()> {
    info!("starting interactive mode");
    let mut tui = Tui::new()?;

    // Message data: (role, content)
    let mut message_data: Vec<(String, String)> = Vec::new();
    let mut startup_msg = format!(
        "Working directory: {}\nEndpoint: {}\nModel: {}",
        working_dir.display(),
        agent.endpoint(),
        agent.model_name()
    );
    if !backend_status.reachable {
        startup_msg.push_str("\n\n");
        startup_msg.push_str(&backend_status.suggestion);
    }
    message_data.push(("system".into(), startup_msg));

    let mut editor = Editor::new(">");
    editor.set_active(true);

    let mut agent_busy = false;
    let mut agent_rx: Option<mpsc::Receiver<AgentEvent>> = None;
    let mut current_assistant_content = String::new();

    loop {
        // Rebuild container each frame
        let mut container = Container::new();
        for (role, content) in &message_data {
            container.add(Box::new(MessageComponent::new(
                role.clone(),
                content.clone(),
            )));
        }
        if agent_busy && !current_assistant_content.is_empty() {
            container.add(Box::new(MessageComponent::new(
                "assistant",
                current_assistant_content.clone(),
            )));
        }
        if agent_busy {
            container.add(Box::new(StatusComponent {
                text: "thinking".into(),
            }));
        }
        container.add(Box::new(editor.clone()));
        tui.container_mut().children = container.children;
        tui.draw()?;

        // Check for agent events
        if let Some(ref mut rx) = agent_rx {
            match rx.try_recv() {
                Ok(event) => match event {
                    AgentEvent::Text { content } => {
                        current_assistant_content.push_str(&content);
                        continue; // redraw immediately
                    }
                    AgentEvent::ToolCall { name, arguments } => {
                        // Save current assistant text before showing tool call
                        if !current_assistant_content.is_empty() {
                            message_data
                                .push(("assistant".into(), current_assistant_content.clone()));
                            current_assistant_content.clear();
                        }
                        message_data
                            .push(("tool".into(), format!("Calling {name}({arguments})")));
                        continue;
                    }
                    AgentEvent::ToolResult {
                        name,
                        output,
                        is_error,
                    } => {
                        let status = if is_error { "ERROR" } else { "OK" };
                        message_data.push((
                            "tool".into(),
                            format!("{name} result [{status}]:\n{output}"),
                        ));
                        continue;
                    }
                    AgentEvent::Usage {
                        prompt_tokens,
                        completion_tokens,
                    } => {
                        // Could display token usage in TUI; for now, ignore
                        let _ = (prompt_tokens, completion_tokens);
                        continue;
                    }
                    AgentEvent::TurnDone => {
                        let content = if current_assistant_content.is_empty() {
                            "(no response)".to_string()
                        } else {
                            std::mem::take(&mut current_assistant_content)
                        };
                        message_data.push(("assistant".into(), content));
                        agent_busy = false;
                        editor.set_active(true);
                        agent_rx = None;
                        continue;
                    }
                    AgentEvent::Error { message } => {
                        warn!("agent error: {}", message);
                        if !current_assistant_content.is_empty() {
                            message_data.push(("assistant".into(), std::mem::take(&mut current_assistant_content)));
                        }
                        message_data.push(("system".into(), format!("Error: {message}")));
                        agent_busy = false;
                        editor.set_active(true);
                        agent_rx = None;
                        continue;
                    }

                },
                Err(mpsc::error::TryRecvError::Empty) => {}
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    message_data.push(("system".into(), "Agent disconnected. The LLM may not be running.".into()));
                    agent_rx = None;
                    agent_busy = false;
                    editor.set_active(true);
                }
            }
        }

        // Poll input
        match tui.poll_event()? {
            Some(Event::Key(key)) => {
                if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                    break;
                }
                if !agent_busy {
                    if let Some(action) = editor.handle_input(key) {
                        match action {
                            InputAction::Submit(text) => {
                                // Handle slash commands
                                if let Some(slash) = slash::parse(&text) {
                                    match slash {
                                        SlashAction::Quit => break,
                                        SlashAction::Clear => {
                                            message_data.clear();
                                            message_data.push((
                                                "system".into(),
                                                format!(
                                                    "Working directory: {}",
                                                    working_dir.display()
                                                ),
                                            ));
                                            editor.clear();
                                            continue;
                                        }
                                        SlashAction::Model(m) => {
                                            agent.set_model(&m);
                                            message_data.push((
                                                "system".into(),
                                                format!("Switched to model: {m}"),
                                            ));
                                            editor.clear();
                                            continue;
                                        }
                                        SlashAction::Session => {
                                            let session_info = {
                                                let session = agent.session_clone();
                                                let s = session.blocking_lock();
                                                format!(
                                                    "Session: {}\nCreated: {}\nWorking directory: {}\nMessages: {}\nTokens: {}↑ {}↓",
                                                    &s.id[..8],
                                                    s.created_at,
                                                    s.working_dir,
                                                    s.messages.len(),
                                                    s.total_prompt_tokens,
                                                    s.total_completion_tokens
                                                )
                                            };
                                            message_data.push(("system".into(), session_info));
                                            editor.clear();
                                            continue;
                                        }
                                        SlashAction::Copy => {
                                            let last = message_data
                                                .iter()
                                                .rev()
                                                .find(|(role, _)| role == "assistant")
                                                .map(|(_, content)| content.clone());
                                            if let Some(text) = last {
                                                let copied = try_copy_to_clipboard(&text);
                                                message_data.push(("system".into(), if copied {
                                                    "Copied last assistant message to clipboard.".into()
                                                } else {
                                                    "Failed to copy to clipboard.".into()
                                                }));
                                            } else {
                                                message_data.push(("system".into(), "No assistant message to copy.".into()));
                                            }
                                            editor.clear();
                                            continue;
                                        }
                                        SlashAction::Help => {
                                            message_data
                                                .push(("system".into(), slash::help_text()));
                                            editor.clear();
                                            continue;
                                        }
                                        SlashAction::Unknown(msg) => {
                                            message_data.push(("system".into(), msg));
                                            editor.clear();
                                            continue;
                                        }
                                    }
                                }
                                message_data.push(("user".into(), text.clone()));
                                agent_busy = true;
                                editor.set_active(false);
                                current_assistant_content.clear();

                                let (tx, rx) = mpsc::channel(64);
                                agent_rx = Some(rx);
                                let agent_clone = agent.clone();
                                tokio::spawn(async move {
                                    let _ = agent_clone.run(text, tx).await;
                                });
                            }
                            InputAction::Quit => {
                                break;
                            }
                            InputAction::Cancel => {}
                        }
                    }
                }
            }
            Some(Event::Resize(cols, rows)) => {
                tui.resize(cols, rows);
            }
            None => {}
            _ => {}
        }
    }

    tui.shutdown()?;
    println!("\nSession saved.");
    Ok(())
}

fn try_copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        if let Ok(mut child) = std::process::Command::new("pbcopy")
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            use std::io::Write;
            if let Some(stdin) = child.stdin.take() {
                let mut stdin = stdin;
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return true;
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(mut child) = std::process::Command::new("wl-copy")
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            use std::io::Write;
            if let Some(stdin) = child.stdin.take() {
                let mut stdin = stdin;
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return true;
        }
        if let Ok(mut child) = std::process::Command::new("xclip")
            .args(["-selection", "clipboard"])
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            use std::io::Write;
            if let Some(stdin) = child.stdin.take() {
                let mut stdin = stdin;
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
            return true;
        }
    }
    false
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
"#
    .to_string();

    if !agents_md.is_empty() {
        prompt.push_str("\nDocumentation:\n");
        prompt.push_str(agents_md);
    }

    prompt
}
