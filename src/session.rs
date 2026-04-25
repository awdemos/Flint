use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::llm::Message;

/// A persisted session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub created_at: String,
    pub working_dir: String,
    pub messages: Vec<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub total_prompt_tokens: u64,
    #[serde(default)]
    pub total_completion_tokens: u64,
}

impl Session {
    pub fn new(working_dir: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            working_dir: working_dir.into(),
            messages: Vec::new(),
            title: None,
            total_prompt_tokens: 0,
            total_completion_tokens: 0,
        }
    }

    pub fn session_dir() -> Result<PathBuf> {
        let data = dirs::data_dir().context("no data dir")?;
        let dir = data.join("llmclient-rust").join("sessions");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    pub fn path(&self) -> Result<PathBuf> {
        Ok(Self::session_dir()?.join(format!("{}.json", self.id)))
    }

    pub fn save(&self) -> Result<()> {
        let path = self.path()?;
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, json)?;
        Ok(())
    }

    pub fn load(id: &str) -> Result<Self> {
        let path = Self::session_dir()?.join(format!("{id}.json"));
        let json = std::fs::read_to_string(&path)?;
        let session: Session = serde_json::from_str(&json)?;
        Ok(session)
    }

    pub fn list() -> Result<Vec<Session>> {
        let dir = Self::session_dir()?;
        let mut sessions = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                if let Ok(json) = std::fs::read_to_string(&path) {
                    if let Ok(session) = serde_json::from_str::<Session>(&json) {
                        sessions.push(session);
                    }
                }
            }
        }
        sessions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(sessions)
    }

    pub fn latest() -> Result<Option<Session>> {
        let sessions = Self::list()?;
        Ok(sessions.into_iter().next())
    }

    pub fn export_to_markdown(&self, path: &std::path::Path) -> Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(path)?;
        writeln!(file, "# Session {}\n", self.id)?;
        writeln!(file, "**Created:** {}\n", self.created_at)?;
        writeln!(file, "**Working directory:** {}\n", self.working_dir)?;
        if let Some(title) = &self.title {
            writeln!(file, "**Title:** {title}\n")?;
        }
        writeln!(file, "---\n")?;

        for msg in &self.messages {
            match msg.role.as_str() {
                "system" => {
                    writeln!(file, "## System\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "{content}\n")?;
                    }
                }
                "user" => {
                    writeln!(file, "## User\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "{content}\n")?;
                    }
                }
                "assistant" => {
                    writeln!(file, "## Assistant\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "{content}\n")?;
                    }
                    if let Some(tool_calls) = &msg.tool_calls {
                        for tc in tool_calls {
                            if let Some(func) = &tc.function {
                                let name = func.name.as_deref().unwrap_or("?");
                                writeln!(file, "**Tool call:** `{}({})`\n", name, func.arguments)?;
                            }
                        }
                    }
                }
                "tool" => {
                    writeln!(file, "## Tool Result\n")?;
                    if let Some(content) = &msg.content {
                        writeln!(file, "```\n{content}\n```\n")?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
